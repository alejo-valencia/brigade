//! What a person must know about the queue, for the list and for `brigade list`.
use crate::{
    credits::aic,
    project::Project,
    queue::{missing, Seen},
    term::{Color, BLUE, GRAY, GREEN, YELLOW},
    tickets::State,
    tmux::now,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    Needs,
    Working,
    Waiting,
    Next,
    Drafts,
    Done,
}
impl Section {
    pub const ALL: [Self; 6] = [
        Self::Needs,
        Self::Working,
        Self::Waiting,
        Self::Next,
        Self::Drafts,
        Self::Done,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Self::Needs => "Needs you",
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Next => "Next",
            Self::Drafts => "Drafts",
            Self::Done => "Done",
        }
    }
}
/// A ticket as the list shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub number: String,
    pub title: String,
    pub section: Section,
    /// For example a question, or the reason of a wait.
    pub text: String,
    /// What the agent would do. Only a question has it.
    pub recommend: Option<String>,
    /// For example `12m`.
    pub time: String,
    pub credits: f64,
}
#[derive(Clone, Debug, Default)]
pub struct Board {
    /// The newest result is the first one of its section.
    pub cards: Vec<Card>,
    /// Everything that was used in this workspace.
    pub credits: f64,
    /// The tickets that can work at the same time.
    pub slots: usize,
    pub problem: Option<String>,
}

pub fn color(state: State) -> Color {
    match state {
        State::Asks => YELLOW,
        State::Working => GREEN,
        State::Waits | State::Publishing => BLUE,
        State::Draft | State::Ready | State::Done | State::Dropped => GRAY,
    }
}
/// Local time as HH:MM.
pub fn clock(at: i64) -> String {
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&at, &mut t) };
    format!("{:02}:{:02}", t.tm_hour, t.tm_min)
}
fn duration(seconds: i64) -> String {
    match seconds {
        ..60 => format!("{}s", seconds.max(0)),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
        _ => format!("{}d {}h", seconds / 86400, seconds % 86400 / 3600),
    }
}
fn card(seen: &Seen, all: &[Seen]) -> Option<Card> {
    let (ticket, run) = (&seen.ticket, &seen.run);
    let since = |at: i64| duration(now() - at);
    let mut recommend = None;
    let (section, text, time) = match ticket.state {
        State::Asks => {
            // A person can write this state by hand, and then there is no question.
            let question = run.question.as_ref();
            recommend = question.map(|q| q.recommend.clone());
            let text = question.map_or(String::new(), |q| q.text.clone());
            (Section::Needs, text, since(run.ended))
        }
        State::Working if seen.pane.is_some() => {
            let text = if run.unpublished {
                "corrects the publish problem"
            } else if seen.busy {
                "tests and merges its work"
            } else if run.fresh {
                "prepares its checkout"
            } else {
                ""
            };
            (Section::Working, text.into(), since(run.started))
        }
        State::Waits => {
            let wait = run.wait.as_ref()?;
            let next = format!("next look {}", clock(wait.next));
            (Section::Waiting, wait.reason.clone(), next)
        }
        State::Publishing => (
            Section::Waiting,
            "is merged, and the publish command runs".into(),
            since(run.ended),
        ),
        State::Working | State::Ready => {
            let missing = missing(seen, all);
            let text = if !run.conversation.is_empty() {
                "continues soon".into()
            } else if missing.is_empty() {
                String::new()
            } else {
                format!("after {}", missing.join(", "))
            };
            (Section::Next, text, String::new())
        }
        State::Draft => (Section::Drafts, String::new(), String::new()),
        State::Done => {
            let text = ticket.result().unwrap_or_default().to_owned();
            (Section::Done, text, String::new())
        }
        State::Dropped => return None,
    };
    Some(Card {
        number: ticket.number.clone(),
        title: ticket.title.clone(),
        section,
        text,
        recommend,
        time,
        credits: run.credits,
    })
}
impl Project {
    pub fn board(&self, all: &[Seen]) -> Board {
        let mut cards: Vec<_> = all.iter().filter_map(|s| card(s, all)).collect();
        let ended = |card: &Card| {
            let seen = all.iter().find(|s| s.ticket.number == card.number);
            seen.map_or(0, |s| s.run.ended)
        };
        cards.sort_by_key(|c| {
            let newest = if c.section == Section::Done {
                -ended(c)
            } else {
                0
            };
            (c.section, newest)
        });
        let tickets: f64 = all.iter().map(|s| s.run.credits).sum();
        Board {
            cards,
            credits: tickets + self.credits(crate::project::MAIN) + self.old_credits(),
            slots: self.settings().map_or(0, |s| s.agents),
            problem: None,
        }
    }
}
impl Board {
    pub fn count(&self, section: Section) -> usize {
        self.cards.iter().filter(|c| c.section == section).count()
    }
    /// The board as text, for an agent or a pipe. Only the newest results are in it.
    pub fn text(&self, results: usize) -> String {
        let mut text = String::new();
        for section in Section::ALL {
            let count = self.count(section);
            if count == 0 {
                continue;
            }
            let head = match section {
                Section::Working => format!("{count} of {} at the same time", self.slots),
                _ => count.to_string(),
            };
            text.push_str(&format!("{} ({head}):\n", section.title()));
            let most = match section {
                Section::Done => results,
                _ => usize::MAX,
            };
            let cards = self.cards.iter().filter(|c| c.section == section);
            for card in cards.take(most) {
                text.push_str(&format!("  {} {}", card.number, card.title));
                let mut facts = vec![card.time.clone()];
                facts.extend((card.credits >= 0.05).then(|| aic(card.credits)));
                facts.retain(|f| !f.is_empty());
                if !facts.is_empty() {
                    text.push_str(&format!(" ({})", facts.join(", ")));
                }
                text.push('\n');
                let lines = card.text.lines().filter(|l| !l.trim().is_empty());
                text.extend(lines.map(|l| format!("      {l}\n")));
                if let Some(recommend) = &card.recommend {
                    text.push_str(&format!("      Recommended: {recommend}\n"));
                }
            }
            if count > most {
                text.push_str(&format!("  and {} more\n", count - most));
            }
        }
        if text.is_empty() {
            text.push_str("There are no tickets.\n");
        }
        text + &format!("Credits of this workspace: {}", aic(self.credits))
    }
}
