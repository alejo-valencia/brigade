//! The rules of the queue: what happens next with each ticket. These functions only decide. `watch`
//! does the work.
use crate::{
    tickets::{same, State, Ticket},
    tmux::{has_input, readable, Pane},
    work::Run,
};

/// Copilot asks this one time for each new folder. The user answered it for this workspace.
const TRUST: &str = "Do you trust the files in this folder?";
/// Copilot shows this below its input line while it works.
pub const BUSY: &str = "ctrl+c interrupt";
/// The title of the dialog at the credit limit of a session.
const LIMIT: &str = "Session limit reached";
/// Problems between Copilot and its service. They end without a change in the ticket.
const ERRORS: [&str; 5] = [
    "Execution failed",
    "Failed to get response from the AI model",
    "hit your rate limit",
    "reached your weekly rate limit",
    "hit a rate limit",
];
/// A terminal that wrote nothing for this number of seconds is quiet.
const QUIET: i64 = 5;
/// The window of a ticket that does not work any more closes after this time at the latest. It is
/// long, because Copilot saves some conversations only at the end of a turn.
const LINGER: i64 = 600;
const MOST_REMINDERS: u32 = 3;
const MOST_CRASHES: u32 = 3;

/// A ticket with everything that the rules need.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub ticket: Ticket,
    pub run: Run,
    pub pane: Option<Pane>,
    pub screen: Vec<String>,
    /// A command of Brigade runs for it, for example the tests before the merge.
    pub busy: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Answer the trust question.
    Trust,
    Close,
    /// Ask the user for more credits.
    Limit,
    /// The agent stopped and did not say why.
    Remind,
    /// Ask the user, because nothing else helped.
    Trouble(String),
    /// Copilot has a problem that can end by itself.
    Copilot(String),
    /// Look if a wait is over.
    Look,
    /// Remove the checkout.
    Free,
}

impl Seen {
    fn has(&self, text: &str) -> bool {
        self.screen.iter().any(|l| l.contains(text))
    }
    fn idle(&self, quiet: i64) -> bool {
        let pane = self.pane.as_ref();
        !self.busy && !self.has(BUSY) && pane.is_some_and(|p| p.failed || p.quiet >= quiet)
    }
    /// The last lines that the agent wrote.
    fn end(&self, lines: usize) -> String {
        let text = readable(&self.screen);
        let all: Vec<_> = text.lines().collect();
        all[all.len().saturating_sub(lines)..].join("\n")
    }
    fn started(&self) -> bool {
        !self.run.conversation.is_empty()
    }
    /// Copilot refuses to open a conversation that used all of its credits.
    fn spent(&self) -> bool {
        self.started() && self.run.credits.ceil() >= f64::from(self.run.limit)
    }
    /// It works, and its window is open.
    fn active(&self) -> bool {
        self.ticket.state == State::Working && self.pane.is_some()
    }
    fn merged(&self) -> bool {
        self.run.merged || matches!(self.ticket.state, State::Publishing | State::Done)
    }
    pub fn step(&self, now: i64, patience: i64) -> Step {
        let Some(pane) = &self.pane else {
            return match self.ticket.state {
                State::Working if self.run.crashes >= MOST_CRASHES => Step::Trouble(format!(
                    "The session of this ticket ended {MOST_CRASHES} times immediately after its start."
                )),
                State::Working | State::Ready if self.spent() => Step::Limit,
                State::Waits if self.run.wait.as_ref().is_none_or(|w| now >= w.next) => Step::Look,
                State::Done | State::Dropped if self.run.checkout.is_some() => Step::Free,
                _ => Step::Nothing,
            };
        };
        if self.ticket.state != State::Working {
            let late = now - self.run.ended > LINGER;
            let held = matches!(self.ticket.state, State::Draft | State::Dropped);
            let end = held || self.idle(QUIET) || (late && !self.busy);
            return if end { Step::Close } else { Step::Nothing };
        }
        if pane.failed {
            let text = self.end(8);
            return if self.run.errors >= MOST_CRASHES {
                Step::Trouble(format!("The Copilot CLI ends with an error:\n{text}"))
            } else {
                Step::Copilot(format!("The Copilot CLI ended: {text}"))
            };
        }
        // The same words can be in the work of an agent, but then the input line is there too.
        if !has_input(&self.screen) {
            if self.has(TRUST) {
                return Step::Trust;
            }
            if self.has(LIMIT) {
                return Step::Limit;
            }
        }
        // The setup command can be quiet for a long time.
        if self.run.fresh || !self.idle(QUIET) {
            return Step::Nothing;
        }
        let end = self.end(6);
        let mut lines = end.lines();
        if let Some(error) = lines.find(|l| ERRORS.iter().any(|e| l.contains(e))) {
            let sign = |c: char| !c.is_alphanumeric();
            return Step::Copilot(error.trim_start_matches(sign).into());
        }
        // Each note gives the agent more time than the last one.
        if pane.quiet < patience << self.run.reminders.min(MOST_REMINDERS) {
            return Step::Nothing;
        }
        if self.run.reminders < MOST_REMINDERS {
            return Step::Remind;
        }
        let end = self.end(12);
        Step::Trouble(format!(
            "The agent stopped and did not say why. The end of its screen:\n{end}"
        ))
    }
}

/// The tickets that `seen` waits for.
pub fn missing<'a>(seen: &'a Seen, all: &'a [Seen]) -> Vec<&'a str> {
    let open = |number: &&String| {
        let found = all.iter().find(|s| same(&s.ticket.number, number));
        found.is_some_and(|s| !s.merged() && s.ticket.state != State::Dropped)
    };
    let after = seen.ticket.after.iter();
    after.filter(open).map(String::as_str).collect()
}
/// The tickets that start or continue now, if `slots` tickets can work at the same time.
pub fn next(all: &[Seen], slots: usize) -> Vec<String> {
    let active = all.iter().filter(|s| s.active()).count();
    let mut free = slots.saturating_sub(active);
    let down = all.iter().any(|s| {
        let wait = s.run.wait.as_ref();
        s.ticket.state == State::Waits && wait.is_some_and(|w| w.copilot)
    });
    let can = |s: &&Seen| {
        s.pane.is_none()
            && !s.spent()
            && match s.ticket.state {
                State::Working => s.run.crashes < MOST_CRASHES,
                State::Ready if s.started() => true,
                State::Ready => !down && missing(s, all).is_empty(),
                _ => false,
            }
    };
    let mut ready: Vec<_> = all.iter().filter(can).collect();
    // First what was interrupted, then what has an answer, then new work.
    ready.sort_by_key(|s| {
        let working = s.ticket.state == State::Working;
        (!working, !s.started(), !s.ticket.first)
    });
    // Two tickets that work directly in the same folder would change each other's files.
    let direct = |s: &&Seen| s.run.checkout.is_none();
    let mut used: Vec<_> = all.iter().filter(|s| s.active()).filter(direct).collect();
    let mut chosen = Vec::new();
    for seen in ready {
        let alone = seen.ticket.direct || (seen.started() && seen.run.checkout.is_none());
        let taken = used.iter().any(|u| u.ticket.folder == seen.ticket.folder);
        if free == 0 || (alone && taken) {
            continue;
        }
        if alone {
            used.push(seen);
        }
        free -= 1;
        chosen.push(seen.ticket.number.clone());
    }
    chosen
}
/// The tickets whose publish command can run now: one for each repository, and none while an agent
/// corrects a publish problem there.
pub fn to_publish(all: &[Seen]) -> Vec<&Seen> {
    let repo = |s: &Seen| s.run.checkout.as_ref().map(|c| c.repo.clone());
    let publishing = all.iter().filter(|s| s.ticket.state == State::Publishing);
    let mut list: Vec<&Seen> = publishing.collect();
    list.sort_by_key(|s| (!s.run.unpublished, s.run.ended));
    let mut repos = Vec::new();
    list.retain(|s| {
        let mine = repo(s);
        let broken = all.iter().any(|other| {
            let same = repo(other) == mine && other.ticket.number != s.ticket.number;
            same && other.run.unpublished && other.ticket.state.open()
        });
        let first = !repos.contains(&mine);
        repos.push(mine);
        first && (!broken || s.run.unpublished)
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work::Wait;

    fn seen(number: &str, state: State) -> Seen {
        let mut seen = Seen::default();
        seen.ticket.number = number.into();
        seen.ticket.state = state;
        seen.ticket.folder = ".".into();
        seen.run.limit = 100;
        seen
    }
    /// A ticket with a session that wrote nothing for some seconds.
    fn open(number: &str, state: State, quiet: i64, screen: &str) -> Seen {
        let mut seen = seen(number, state);
        seen.run.conversation = "c".into();
        seen.pane = Some(Pane {
            quiet,
            ..Pane::default()
        });
        seen.screen = screen.lines().map(str::to_owned).collect();
        seen
    }

    #[test]
    fn a_ticket_starts_after_the_tickets_that_it_needs() {
        let mut all = vec![
            seen("001", State::Working),
            seen("002", State::Ready),
            seen("003", State::Ready),
            seen("004", State::Ready),
            seen("005", State::Draft),
        ];
        all[0].pane = Some(Pane::default());
        all[1].ticket.after = vec!["001".into()];
        all[3].ticket.first = true;
        assert_eq!(missing(&all[1], &all), ["001"]);
        assert_eq!(next(&all, 2), ["004"]);
        assert_eq!(next(&all, 9), ["004", "003"]);
        // Its work is merged. It is not important that the publish command still runs.
        all[0].ticket.state = State::Publishing;
        assert_eq!(next(&all, 9), ["004", "002", "003"]);
    }

    #[test]
    fn started_work_comes_before_new_work() {
        let mut all = vec![
            seen("001", State::Ready),
            seen("002", State::Ready),
            seen("003", State::Working),
        ];
        all[1].run.conversation = "c".into();
        all[2].run.conversation = "c".into();
        all[1].run.checkout = None;
        all[1].ticket.folder = "a".into();
        assert_eq!(next(&all, 2), ["003", "002"]);
        // During a problem of Copilot, only started tickets try it again.
        let mut waits = seen("004", State::Waits);
        waits.run.wait = Some(Wait {
            reason: String::new(),
            until: None,
            every: None,
            since: 0,
            next: 100,
            tries: 0,
            copilot: true,
        });
        all.push(waits);
        assert_eq!(next(&all, 9), ["003", "002"]);
        // Three short starts are enough.
        all[2].run.crashes = 3;
        assert_eq!(next(&all, 9), ["002"]);
        assert!(matches!(all[2].step(0, 60), Step::Trouble(_)));
        assert_eq!(all[3].step(99, 60), Step::Nothing);
        assert_eq!(all[3].step(100, 60), Step::Look);
    }

    #[test]
    fn work_without_checkouts_in_one_folder_is_not_parallel() {
        let mut all = vec![
            seen("001", State::Ready),
            seen("002", State::Ready),
            seen("003", State::Ready),
        ];
        all[0].ticket.direct = true;
        all[1].ticket.direct = true;
        assert_eq!(next(&all, 3), ["001", "003"]);
    }

    #[test]
    fn a_silent_agent_gets_notes_and_then_the_user_gets_a_question() {
        let step = |quiet, reminders, screen: &str| {
            let mut seen = open("001", State::Working, quiet, screen);
            seen.run.reminders = reminders;
            seen.step(0, 60)
        };
        let done = " Done.\n─────\n❯\n─────";
        assert_eq!(step(59, 0, done), Step::Nothing);
        assert_eq!(step(60, 0, done), Step::Remind);
        assert_eq!(step(60, 1, done), Step::Nothing);
        assert_eq!(step(120, 1, done), Step::Remind);
        let Step::Trouble(text) = step(480, 3, done) else {
            panic!("no question");
        };
        assert!(text.ends_with("screen:\nDone."), "{text}");
        // A long command is not silence.
        let busy = format!("{done}\n Thinking · {BUSY}");
        assert_eq!(step(900, 3, &busy), Step::Nothing);
        let mut merges = open("001", State::Working, 900, done);
        merges.busy = true;
        assert_eq!(merges.step(0, 60), Step::Nothing);
    }

    #[test]
    fn a_problem_of_copilot_is_not_a_problem_of_the_ticket() {
        let screen = " I run the tests.\n ✗ Execution failed: Failed to get response from the AI model\n─────\n❯\n─────";
        let error = open("001", State::Working, 6, screen);
        let Step::Copilot(text) = error.step(0, 60) else {
            panic!("no error");
        };
        assert!(text.starts_with("Execution failed: Failed"), "{text}");
        // An old error above newer work has no effect.
        let old = format!("{screen}\n").replace("─────\n❯", "a\nb\nc\nd\ne\nf\n─────\n❯");
        let old = open("001", State::Working, 6, &old);
        assert_eq!(old.step(0, 60), Step::Nothing);
        let mut limit = open("001", State::Working, 1, " Session limit reached\n ❯ Add");
        assert_eq!(limit.step(0, 60), Step::Limit);
        let text = open(
            "001",
            State::Working,
            1,
            " Session limit reached\n─────\n❯\n─────",
        );
        assert_eq!(text.step(0, 60), Step::Nothing);
        // After an answer or a crash, it has no window, and Copilot would refuse to continue.
        limit.ticket.state = State::Ready;
        limit.pane = None;
        assert_eq!(next(&[limit.clone()], 3), ["001"]);
        limit.run.credits = 99.2;
        assert_eq!(limit.step(0, 60), Step::Limit);
        assert!(next(&[limit], 3).is_empty());
    }

    #[test]
    fn a_window_closes_when_its_ticket_does_not_work_any_more() {
        let mut asks = open("001", State::Asks, 1, "");
        asks.run.ended = 100;
        assert_eq!(asks.step(110, 60), Step::Nothing);
        assert_eq!(asks.step(701, 60), Step::Close);
        assert_eq!(open("001", State::Done, 5, "").step(0, 60), Step::Close);
        assert_eq!(open("001", State::Dropped, 0, "").step(0, 60), Step::Close);
    }

    #[test]
    fn one_ticket_of_a_repository_publishes_at_a_time() {
        let publishing = |number: &str, ended| {
            let mut seen = seen(number, State::Publishing);
            seen.run.ended = ended;
            seen
        };
        let mut all = vec![publishing("001", 20), publishing("002", 10)];
        let numbers = |all: &[Seen]| -> Vec<String> {
            let list = to_publish(all);
            list.iter().map(|s| s.ticket.number.clone()).collect()
        };
        assert_eq!(numbers(&all), ["002"]);
        // The agent of 003 corrects the problem, so the others wait.
        let mut broken = seen("003", State::Working);
        broken.run.unpublished = true;
        all.push(broken);
        assert!(numbers(&all).is_empty());
        all[2].ticket.state = State::Publishing;
        assert_eq!(numbers(&all), ["003"]);
    }
}
