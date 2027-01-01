//! The program beside the main agent. It shows the list, opens what the user selects, delivers
//! waiting messages and reports silent agents.
use crate::{
    agents::Card,
    mail::{silent, Entry, Kind},
    team::{Team, MAIN, USER},
    term::{Event, Screen, YELLOW},
    tickets::Ticket,
    tmux::{asks, now, prefix, readable, tmux, Pane, Session},
    view::{color, Act, Facts, Item, Member, Mood, News, View},
};
use anyhow::{bail, Context, Result};
use std::{
    collections::HashMap,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// Copilot asks this one time for each new folder. The user answered it for the main agent.
const TRUST: &str = "Do you trust the files in this folder?";
/// Copilot shows this below its input line while it works.
const BUSY: &str = "ctrl+c interrupt";
/// A window with fewer columns has no space for the list beside the main agent.
const NARROW: usize = 90;

/// Local time as HH:MM.
pub fn clock(at: i64) -> String {
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&at, &mut t) };
    format!("{:02}:{:02}", t.tm_hour, t.tm_min)
}
fn news(e: &Entry) -> News {
    let name = |name: &str| if name == USER { "you" } else { name }.to_owned();
    // The path of a ticket is long, and its number says the same.
    let words = e.text.lines().next().unwrap_or_default().split(' ');
    let text: Vec<_> = words.filter(|w| !w.contains("/.brigade/")).collect();
    let closed = if e.kind == Kind::Stop { "closed. " } else { "" };
    let way = if e.from == e.to {
        name(&e.to)
    } else {
        format!("{} → {}", name(&e.from), name(&e.to))
    };
    News {
        time: clock(e.at),
        way,
        text: format!("{closed}{}", text.join(" ")),
    }
}
fn mood(card: &Card) -> Option<Mood> {
    let pane = card.pane.as_ref()?;
    if pane.failed {
        return Some(Mood::Failed);
    }
    if card.agent.name == MAIN {
        if asks(&card.screen) {
            return Some(Mood::Asks);
        }
        let busy = card.screen.iter().any(|l| l.contains(BUSY));
        return busy.then_some(Mood::Working);
    }
    let busy = pane.quiet < 5;
    Some(if busy { Mood::Working } else { Mood::Idle })
}
fn facts(team: &Team, cards: &[Card]) -> Result<Facts> {
    let mut tickets = team.tickets();
    // What waits for the user comes first.
    tickets.sort_by_key(|t| color(&t.state) != YELLOW);
    let entries = team.entries();
    let costs = team.costs(&entries, cards)?;
    let member = |card: &Card| {
        let main = card.agent.name == MAIN;
        let work = card.run.as_ref().map_or("", |r| r.work.trim());
        let mut words = work.split(|c: char| !c.is_ascii_alphanumeric());
        // The work usually names a ticket, and its title says more than the message.
        let text = match words.find_map(|w| tickets.iter().find(|t| t.number == w)) {
            Some(t) => format!("{} {}", t.number, t.title),
            _ if main || work.is_empty() => card.agent.does.clone(),
            _ => work.lines().next().unwrap_or_default().into(),
        };
        let mood = mood(card);
        let state = match mood {
            Some(Mood::Asks) => Some((Mood::Asks, "asks you".into())),
            Some(mood) if main => Some((mood, "working".into())),
            Some(mood) => Some((mood, card.state())),
            None => None,
        };
        let mut costs = costs.iter().filter(|c| c.1 > 0.0);
        let credits = costs.find(|c| c.0 == card.agent.name).map(|c| c.1);
        Member {
            name: card.agent.name.clone(),
            window: card.pane.as_ref().map(|p| p.window.clone()),
            state,
            credits,
            text,
            waiting: card.waiting,
        }
    };
    let mut members: Vec<_> = cards.iter().map(member).collect();
    let window = |m: &Member| m.window.as_ref().and_then(|w| w.parse::<usize>().ok());
    members.sort_by_key(|m| (m.window.is_none(), window(m)));
    Ok(Facts {
        news: entries.iter().map(news).collect(),
        credits: costs.iter().map(|c| c.1).sum(),
        members,
        tickets,
        ..Facts::default()
    })
}

/// Answer the trust question, deliver messages, and report agents that stopped silently.
fn serve(team: &Team, session: &Session, cards: &[Card], patience: i64) -> Result<()> {
    for card in cards {
        let Some(pane) = card.pane.as_ref().filter(|p| !p.failed) else {
            continue;
        };
        let name = &card.agent.name;
        let silent = |asked| silent(asked, now(), pane.quiet, patience);
        team.deliver(session, name)?;
        if name == MAIN {
            continue;
        }
        if card.screen.iter().any(|l| l.contains(TRUST)) {
            tmux(&["send-keys", "-t", &pane.id, "Enter"])?;
        } else if card.waiting == 0 && card.owes.is_some_and(silent) {
            let text = readable(&card.screen);
            let lines: Vec<_> = text.lines().collect();
            let end = lines[lines.len().saturating_sub(20)..].join("\n");
            team.report_silence(session, name, &end)?;
        }
    }
    Ok(())
}
/// The point in the tab of each window. Each change draws the screen again, so write only changes.
fn mark(cards: &[Card], known: &mut HashMap<String, String>) -> Result<()> {
    for card in cards {
        let Some(pane) = &card.pane else { continue };
        let state = match mood(card) {
            Some(Mood::Working) => "working",
            Some(Mood::Failed) => "failed",
            Some(Mood::Idle) => "idle",
            Some(Mood::Asks) => "asks",
            None => "",
        };
        if known.insert(pane.id.clone(), state.into()).as_deref() != Some(state) {
            tmux(&["set-option", "-w", "-t", &pane.id, "@state", state])?;
        }
    }
    Ok(())
}
/// Where the list is, and in how much space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Place {
    /// The columns of its window.
    total: usize,
    /// The main agent is in the same window.
    beside: bool,
    /// The terminal of the person has no space for both, for example a phone.
    narrow: bool,
}
impl Place {
    /// Give the list a useful width beside the main agent, or a window of its own.
    fn correct(self, own: &str, session: &Session, main: &str) -> Result<()> {
        let columns = (self.total / 3).clamp(30, 56).to_string();
        let window = session.target("");
        let args: &[&str] = match (self.beside, self.narrow) {
            (true, true) => &["break-pane", "-d", "-n", "team", "-s", own, "-t", &window],
            (false, false) => &["join-pane", "-d", "-h", "-l", "40", "-s", own, "-t", main],
            (true, false) => &["resize-pane", "-t", own, "-x", &columns],
            (false, true) => return Ok(()),
        };
        tmux(args)?;
        Ok(())
    }
}
/// Open a ticket above the windows of the person who asked for it.
fn open_ticket(team: &Team, session: &Session, number: &str) -> Result<Child> {
    let client = session.client()?.context("nobody looks at the team")?;
    let width = client.width.saturating_sub(4).min(110);
    let most = client.height.saturating_sub(3);
    // The frame of the window needs two lines.
    let height = (team.ticket_height(number, width.saturating_sub(2))? + 2).min(most);
    let popup = Command::new("tmux")
        .args(["-u", "display-popup", "-E", "-b", "rounded"])
        .args(["-c", &client.name, "-w", &width.to_string()])
        .args(["-h", &height.to_string()])
        .args(["-S", "fg=#ea580c", "-T", &format!(" Ticket {number} ")])
        .args(["-e", &format!("BRIGADE_ROOT={}", team.root.display())])
        .arg(std::env::current_exe()?)
        .args(["show-ticket", number])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    popup.context("open the ticket")
}

/// What the loop knows about the team.
struct Watch<'a> {
    team: &'a Team,
    own: String,
    patience: i64,
    cards: Vec<Card>,
    facts: Facts,
    /// The place at the last look.
    place: Place,
    /// The options of the strip that are set already.
    states: HashMap<String, String>,
    /// The last known credits of each conversation. A question hides them for some time.
    credits: HashMap<String, f64>,
    popups: Vec<Child>,
}
impl Watch<'_> {
    fn main(&self) -> Option<&Pane> {
        let main = self.cards.iter().find(|c| c.agent.name == MAIN)?;
        main.pane.as_ref()
    }
    /// Look at the team one time, and do the work of the list.
    fn look(&mut self, view: &mut View) -> Result<()> {
        self.popups.retain_mut(|p| matches!(p.try_wait(), Ok(None)));
        let format = "#{window_width} #{window_index} #{pane_active}";
        let own = tmux(&["display-message", "-p", "-t", &self.own, format])?;
        let [total, window, active] = own.split(' ').collect::<Vec<_>>()[..] else {
            bail!("tmux did not tell the place of the list");
        };
        view.tick(active == "1");
        self.cards = self.team.cards()?;
        for card in &mut self.cards {
            let Some(run) = &card.run else { continue };
            if let Some(credits) = card.session {
                self.credits.insert(run.conversation.clone(), credits);
            }
            card.session = self.credits.get(&run.conversation).copied();
        }
        let facts = facts(self.team, &self.cards)?;
        let prefix = std::mem::take(&mut self.facts.prefix);
        self.facts = Facts { prefix, ..facts };
        let Some(session) = Session::find(self.team)? else {
            return Ok(());
        };
        if self.cards.iter().all(|c| c.pane.is_none()) {
            // The user left the main agent, and nobody else works.
            tmux(&["kill-session", "-t", &format!("={}", session.name)])?;
        }
        // A problem with the screen must not stop the messages.
        let served = serve(self.team, &session, &self.cards, self.patience);
        served.and(self.arrange(&session, total.parse()?, window))
    }
    /// Keep the list in its place and the strip up to date.
    fn arrange(&mut self, session: &Session, total: usize, window: &str) -> Result<()> {
        mark(&self.cards, &mut self.states)?;
        let waiting = |t: &&Ticket| color(&t.state) == YELLOW;
        let waits = match self.facts.tickets.iter().filter(waiting).count() {
            0 => String::new(),
            n => n.to_string(),
        };
        if self.states.get("@waits") != Some(&waits) {
            let target = session.target("");
            tmux(&["set-option", "-t", &target, "@waits", &waits])?;
            self.states.insert("@waits".into(), waits);
        }
        let Some(main) = self.main() else {
            return Ok(());
        };
        let place = Place {
            total,
            beside: main.window == window,
            narrow: session.client()?.map_or(total, |c| c.width) < NARROW,
        };
        if place != self.place {
            place.correct(&self.own, session, &main.id)?;
            self.place = place;
        }
        Ok(())
    }
    fn act(&mut self, act: Act, view: &mut View) -> Result<()> {
        let session = Session::find(self.team)?.context("the team is not open")?;
        let main = self.main().map_or(&self.own, |p| &p.id).clone();
        let (item, mouse) = match act {
            Act::Open(item) => (Some(item), false),
            Act::Click(item) => (Some(item), true),
            Act::Leave => (None, true),
        };
        let agent = matches!(item, Some(Item::Agent(_)));
        if mouse || agent {
            // The next key belongs to the main agent again.
            tmux(&["select-pane", "-t", &main])?;
            view.focused = false;
        }
        match item {
            Some(Item::Ticket(number)) => {
                self.popups.push(open_ticket(self.team, &session, &number)?);
            }
            Some(Item::Agent(name)) => {
                let card = self.cards.iter().find(|c| c.agent.name == name);
                match card.and_then(|c| c.pane.as_ref()) {
                    Some(pane) => {
                        tmux(&["select-window", "-t", &pane.id])?;
                    }
                    None => view.say(format!("{name} is not open. {MAIN} opens it.")),
                }
            }
            None => {
                tmux(&["select-window", "-t", &main])?;
            }
        }
        Ok(())
    }
}
pub fn watch(team: &Team) -> Result<()> {
    let own = std::env::var("TMUX_PANE").context("this command runs beside the main agent")?;
    let patience = std::env::var("BRIGADE_PATIENCE").ok();
    let mut watch = Watch {
        team,
        own,
        patience: patience.and_then(|s| s.parse().ok()).unwrap_or(20),
        cards: Vec::new(),
        facts: Facts {
            prefix: prefix()?,
            ..Facts::default()
        },
        place: Place::default(),
        states: HashMap::new(),
        credits: HashMap::new(),
        popups: Vec::new(),
    };
    let (mut screen, mut view) = (Screen::open()?, View::default());
    let mut next = Instant::now();
    loop {
        if Instant::now() >= next {
            next = Instant::now() + Duration::from_secs(1);
            let problem = watch.look(&mut view).err();
            watch.facts.problem = problem.map(|p| format!("{p:#}"));
        }
        let (width, height) = screen.size();
        screen.show(&view.draw(&watch.facts, width, height))?;
        let wait = next.saturating_duration_since(Instant::now());
        for event in screen.events(wait)? {
            // A key reaches the list only when it has the keyboard.
            view.focused |= matches!(event, Event::Up | Event::Down | Event::Enter);
            let act = view.on(event);
            if let Some(Err(problem)) = act.map(|act| watch.act(act, &mut view)) {
                view.say(format!("{problem:#}"));
            }
        }
    }
}
