//! The list beside the main agent: all agents and all open tickets at one look. It selects how much
//! text it shows, so that everything fits. Only if its shortest form is too long, it scrolls.
use crate::{
    credits::aic,
    term::{cut, wrap, Color, Event, Line, BLUE, CORE, GRAY, GREEN, PURPLE, RED, YELLOW},
    tickets::Ticket,
};

/// What an agent does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Working,
    Idle,
    Failed,
    /// It waits for an answer of the user.
    Asks,
}
/// An agent as the list shows it.
#[derive(Clone, Debug, Default)]
pub struct Member {
    pub name: String,
    /// The number of its tmux window. Without it, the agent is not open.
    pub window: Option<String>,
    /// For example `working 4m`.
    pub state: Option<(Mood, String)>,
    /// The credits of all its sessions.
    pub credits: Option<f64>,
    /// Its work now, or what it does.
    pub text: String,
    /// Messages that are not in its terminal yet.
    pub waiting: usize,
}
/// A line of the log.
#[derive(Clone, Debug)]
pub struct News {
    pub time: String,
    /// For example `web-dev → main`.
    pub way: String,
    pub text: String,
}
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub members: Vec<Member>,
    /// The credits of the team since its first day.
    pub credits: f64,
    pub tickets: Vec<Ticket>,
    /// The newest one is last.
    pub news: Vec<News>,
    /// The tmux prefix, for example `ctrl+b`.
    pub prefix: String,
    pub problem: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Agent(String),
    Ticket(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Open an item with the keyboard.
    Open(Item),
    /// Open an item with the mouse. The main agent gets the keyboard back.
    Click(Item),
    /// Give the keyboard back to the main agent.
    Leave,
}
/// Lines that belong together, and the item that a click on them opens.
type Block = (Option<usize>, Vec<Line>);

/// The states are free text. The usual words get a color.
pub fn color(state: &str) -> Color {
    let has = |words: &[&str]| words.iter().any(|w| state.contains(w));
    if has(&["you", "user", "wait", "block"]) {
        YELLOW
    } else if has(&["check", "review", "test"]) {
        PURPLE
    } else if has(&["publish", "releas", "merg", "deploy"]) {
        GREEN
    } else if has(&["plan", "design", "build", "work", "progress"]) {
        BLUE
    } else {
        GRAY
    }
}
fn header(name: &str, right: &str, width: usize) -> Line {
    let left = Line::default().title(name);
    let right = if right.is_empty() {
        Line::default()
    } else {
        Line::default().text(format!(" {right}"))
    };
    let rule = width.saturating_sub(left.width() + right.width() + 1);
    left.dim(format!(" {}", "─".repeat(rule))).join(right)
}
fn member(m: &Member, room: usize, column: usize, width: usize) -> Vec<Line> {
    let name = format!("{:<column$}", m.name);
    let credits = m.credits.map_or(Line::default(), |c| {
        let text = Line::default();
        if m.window.is_some() {
            text.text(aic(c))
        } else {
            text.dim(aic(c))
        }
    });
    let Some(window) = &m.window else {
        let text = Line::default().dim(format!("   {name}  {}", m.text));
        return vec![text.right(credits, width)];
    };
    let mut head = Line::default().dim(format!("{window:>2} ")).bold(name);
    if let Some((mood, state)) = &m.state {
        let color = match mood {
            Mood::Working => GREEN,
            Mood::Idle => GRAY,
            Mood::Failed => RED,
            Mood::Asks => YELLOW,
        };
        head = head.text(" ").label(color, state);
    }
    let waits = match m.waiting {
        0 => None,
        1 => Some("1 message waits".to_owned()),
        n => Some(format!("{n} messages wait")),
    };
    if room < 2 {
        head = match waits {
            Some(text) => head.text(" ").label(YELLOW, &text),
            None => head.dim(format!("  {}", m.text)),
        };
        return vec![head.right(credits, width)];
    }
    let mut lines = vec![head.right(credits, width)];
    lines.push(Line::default().dim(format!("   {}", cut(&m.text, width - 3))));
    if let Some(text) = waits {
        let label = Line::default().text("   ").label(YELLOW, &text);
        lines.push(label.dim(" until its input line is free").cut(width));
    }
    lines
}
fn ticket(t: &Ticket, room: usize, width: usize) -> Vec<Line> {
    let state = Line::default().label(color(&t.state), &t.state);
    let number = |line: Line| line.bold(t.number.clone()).text(" ");
    if room < 2 {
        let left = number(Line::default()).text(t.title.clone());
        return vec![left.right(state, width)];
    }
    let place = t.number.chars().count() + 1;
    let indent = || Line::default().text(" ".repeat(place));
    let title = wrap(&t.title, width.saturating_sub(place), room - 1);
    let title = title.into_iter().enumerate().map(|(i, part)| {
        let start = if i == 0 {
            number(Line::default())
        } else {
            indent()
        };
        start.text(part)
    });
    let mut lines: Vec<_> = title.collect();
    let agent = if t.agent.is_empty() { "" } else { "  " };
    let state = state.dim(format!("{agent}{}", t.agent));
    lines.push(indent().join(state).cut(width));
    lines
}
/// The list in one of four forms, from 3 (much space) to 0 (the shortest one).
fn blocks(facts: &Facts, room: usize, width: usize) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let gap = |blocks: &mut Vec<Block>, wanted: bool| {
        if wanted {
            blocks.push((None, vec![Line::default()]));
        }
    };
    gap(&mut blocks, room > 1);
    if let Some(problem) = &facts.problem {
        let text = wrap(problem, width, 3).into_iter();
        let mut lines = vec![Line::default().label(RED, "problem")];
        lines.extend(text.map(|l| Line::default().text(l)));
        blocks.push((None, lines));
        gap(&mut blocks, true);
    }
    let credits = if facts.credits > 0.0 {
        format!("total {}", aic(facts.credits))
    } else {
        String::new()
    };
    blocks.push((None, vec![header("Agents", &credits, width)]));
    let names = facts.members.iter().map(|m| m.name.chars().count());
    let column = names.max().unwrap_or(0);
    let mut closed = Vec::new();
    for (i, m) in facts.members.iter().enumerate() {
        if room == 0 && m.window.is_none() {
            closed.push(m.name.as_str());
            continue;
        }
        let first = i > 0 && facts.members[i - 1].window.is_some();
        gap(&mut blocks, room == 3 && (i == 0 || first));
        blocks.push((Some(i), member(m, room, column, width)));
    }
    if !closed.is_empty() {
        let text = format!("not open: {}", closed.join(", "));
        let lines = wrap(&text, width.saturating_sub(3), 3).into_iter();
        let lines = lines.map(|l| Line::default().dim(format!("   {l}")));
        blocks.push((None, lines.collect()));
    }
    if facts.tickets.is_empty() {
        return blocks;
    }
    gap(&mut blocks, room > 0);
    let waiting = |t: &&Ticket| color(&t.state) == YELLOW;
    let right = match facts.tickets.iter().filter(waiting).count() {
        0 => format!("{} open", facts.tickets.len()),
        1 => "1 waits for you".into(),
        n => format!("{n} wait for you"),
    };
    blocks.push((None, vec![header("Tickets", &right, width)]));
    for (i, t) in facts.tickets.iter().enumerate() {
        gap(&mut blocks, room == 3);
        blocks.push((Some(facts.members.len() + i), ticket(t, room, width)));
    }
    blocks
}
/// The last messages, for space that is still free.
fn news(facts: &Facts, room: usize, free: usize, width: usize) -> Vec<Line> {
    let gap = usize::from(room == 3 && free > 6);
    let count = free.saturating_sub(2 + gap).min(6).min(facts.news.len());
    if count < 2 {
        return Vec::new();
    }
    let news = &facts.news[facts.news.len() - count..];
    let column = news
        .iter()
        .map(|n| n.way.chars().count())
        .max()
        .unwrap_or(0);
    let mut lines = vec![Line::default(), header("Messages", "", width)];
    lines.extend(vec![Line::default(); gap]);
    lines.extend(news.iter().map(|n| {
        let head = Line::default().dim(format!("{}  ", n.time));
        let head = head.text(format!("{:<column$}  ", n.way));
        head.dim(n.text.clone()).cut(width)
    }));
    lines
}

/// The state of the list: what is selected, and how far it is scrolled.
#[derive(Debug, Default)]
pub struct View {
    /// The list has the keyboard.
    pub focused: bool,
    /// A short answer to the last action, in the place of the keys, and the seconds that it stays.
    note: Option<(String, u8)>,
    selected: usize,
    top: usize,
    /// Move the selected item into view.
    follow: bool,
    items: Vec<Item>,
    /// The item in each row of the screen.
    rows: Vec<Option<usize>>,
}
impl View {
    pub fn draw(&mut self, facts: &Facts, width: usize, height: usize) -> Vec<Line> {
        let agents = facts.members.iter().map(|m| Item::Agent(m.name.clone()));
        let tickets = facts.tickets.iter().map(|t| Item::Ticket(t.number.clone()));
        self.items = agents.chain(tickets).collect();
        self.selected = self.selected.min(self.items.len().saturating_sub(1));
        // One column at each side stays free. The left one shows what is selected.
        let inner = width.saturating_sub(2).max(10);
        let space = height.saturating_sub(2);
        let lines = |room| {
            let mut lines: Vec<(Option<usize>, Line)> = Vec::new();
            for (item, block) in blocks(facts, room, inner) {
                lines.extend(block.into_iter().map(|line| (item, line)));
            }
            (room, lines)
        };
        let mut forms = (0..=3).rev().map(lines);
        let form = forms.find(|(_, lines)| lines.len() <= space);
        let (room, mut lines) = form.unwrap_or_else(|| lines(0));
        let over = lines.len().saturating_sub(space);
        if over == 0 {
            let free = space - lines.len();
            lines.extend(
                news(facts, room, free, inner)
                    .into_iter()
                    .map(|l| (None, l)),
            );
        }
        if std::mem::take(&mut self.follow) {
            let mine = |(item, _): &(Option<usize>, Line)| *item == Some(self.selected);
            let first = lines.iter().position(mine).unwrap_or(self.top);
            let last = lines.iter().rposition(mine).unwrap_or(self.top);
            // The first item brings the header into view too.
            let first = if self.selected == 0 { 0 } else { first };
            self.top = self.top.min(first).max((last + 1).saturating_sub(space));
        }
        self.top = self.top.min(over);
        lines.drain(..self.top);
        lines.truncate(space);
        self.rows = lines.iter().map(|(item, _)| *item).collect();
        let edge = |(item, line): (Option<usize>, Line)| {
            let mine = self.focused && item == Some(self.selected);
            let edge = Line::default();
            let edge = if mine {
                edge.color(CORE, "▌")
            } else {
                edge.text(" ")
            };
            edge.join(line)
        };
        let mut screen: Vec<_> = lines.into_iter().map(edge).collect();
        screen.resize(space, Line::default());
        screen.push(self.hidden(over).cut(width));
        screen.push(self.keys(&facts.prefix, width).cut(width));
        screen
    }
    /// How much is out of view, and how to see it.
    fn hidden(&self, over: usize) -> Line {
        let line = Line::default().text(" ");
        if over == 0 {
            return line;
        }
        let part = |sign: &str, n: usize| match n {
            0 => String::new(),
            n => format!("{sign} {n} more  "),
        };
        let text = part("▲", self.top) + &part("▼", over - self.top);
        let line = line.color(CORE, text).dim("scroll: ").bold("wheel");
        if self.focused {
            line.dim(" or ").bold("↑ ↓")
        } else {
            line
        }
    }
    fn keys(&self, prefix: &str, width: usize) -> Line {
        let line = Line::default().text(" ");
        if let Some(note) = &self.note {
            return line.color(CORE, note.0.clone());
        }
        let (enter, agent) = (format!("{prefix} →"), format!("{prefix} 0-9"));
        let keys: &[(&str, &str)] = if self.focused {
            &[("↑ ↓", "select"), ("enter", "open"), ("esc", "back")]
        } else {
            &[("click", "open"), (&enter, "use keys"), (&agent, "agent")]
        };
        let mut shown = line;
        for (i, (key, does)) in keys.iter().enumerate() {
            let gap = if i == 0 { "" } else { "   " };
            let more = shown.clone().text(gap).bold(*key).dim(format!(" {does}"));
            // A key that does not fit stays away.
            if more.width() > width {
                break;
            }
            shown = more;
        }
        shown
    }
    pub fn say(&mut self, note: String) {
        self.note = Some((note, 4));
    }
    /// A second is over. `focused`: the list has the keyboard now.
    pub fn tick(&mut self, focused: bool) {
        let left = self.note.as_ref().map_or(0, |n| n.1);
        if left == 0 || focused != self.focused {
            self.note = None;
        } else if let Some(note) = &mut self.note {
            note.1 -= 1;
        }
        self.focused = focused;
    }
    pub fn on(&mut self, event: Event) -> Option<Act> {
        self.note = None;
        let last = self.items.len().saturating_sub(1);
        match event {
            Event::Up => self.selected = self.selected.saturating_sub(1),
            Event::Down => self.selected = (self.selected + 1).min(last),
            Event::PageUp => self.selected = self.selected.saturating_sub(8),
            Event::PageDown => self.selected = (self.selected + 8).min(last),
            Event::WheelUp => self.top = self.top.saturating_sub(2),
            // `draw` knows the end.
            Event::WheelDown => self.top += 2,
            Event::Enter => return Some(Act::Open(self.items.get(self.selected)?.clone())),
            Event::Leave => return Some(Act::Leave),
            Event::Click(row) => {
                self.selected = (*self.rows.get(row)?)?;
                return Some(Act::Click(self.items.get(self.selected)?.clone()));
            }
        }
        if !matches!(event, Event::WheelUp | Event::WheelDown) {
            self.follow = true;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(open: usize, tickets: usize) -> Facts {
        let names = ["main", "dev", "dev-2", "architect", "pm", "qa", "release"];
        let members = names.iter().enumerate().map(|(i, name)| Member {
            name: (*name).into(),
            window: (i < open).then(|| i.to_string()),
            state: (0 < i && i < open).then(|| (Mood::Working, format!("working {i}m"))),
            credits: (i < open).then_some(10.0),
            text: format!("The work of {name}"),
            waiting: 0,
        });
        let tickets = (1..=tickets).map(|n| Ticket {
            number: format!("{n:03}"),
            title: format!("Ticket {n} has a title that is longer than one line of the list"),
            state: if n == 2 {
                "waiting for you"
            } else {
                "building"
            }
            .into(),
            agent: "dev".into(),
        });
        let news = (0..9).map(|n| News {
            time: format!("10:0{n}"),
            way: "dev → main".into(),
            text: format!("Message {n}"),
        });
        Facts {
            members: members.collect(),
            credits: 16483.2,
            tickets: tickets.collect(),
            news: news.collect(),
            prefix: "ctrl+b".into(),
            problem: None,
        }
    }
    fn text(lines: &[Line]) -> String {
        lines.iter().map(|l| l.plain() + "\n").collect()
    }

    #[test]
    fn all_agents_and_tickets_fit_with_less_text_in_less_space() {
        let facts = facts(4, 6);
        let mut before = usize::MAX;
        for height in [60, 42, 34, 26, 20, 17] {
            let lines = View::default().draw(&facts, 56, height);
            let screen = text(&lines);
            assert_eq!(lines.len(), height, "{screen}");
            assert!(lines.iter().all(|l| l.width() <= 56), "{screen}");
            for name in facts.members.iter().map(|m| &m.name) {
                assert!(
                    screen.contains(name.as_str()),
                    "{name} in {height}:\n{screen}"
                );
            }
            for t in &facts.tickets {
                let head = format!(" {} Ticket", t.number);
                assert!(screen.contains(&head), "{head} in {height}:\n{screen}");
            }
            assert!(!screen.contains("more"), "{height}:\n{screen}");
            let used = screen.lines().filter(|l| !l.trim().is_empty()).count();
            assert!(used <= before, "{height}:\n{screen}");
            before = used;
        }
        let roomy = text(&View::default().draw(&facts, 56, 60));
        assert!(
            roomy.contains("longer than one line\n     of the list"),
            "{roomy}"
        );
        assert!(roomy.contains(" waiting for you   dev"), "{roomy}");
        assert!(roomy.contains("─ total 16,483 AIC\n"), "{roomy}");
        assert!(roomy.contains("10:08  dev → main  Message 8"), "{roomy}");
        let keys = |width| text(&View::default().draw(&facts, width, 60)[59..]);
        assert_eq!(
            keys(56).trim(),
            "click open   ctrl+b → use keys   ctrl+b 0-9 agent"
        );
        assert_eq!(keys(46).trim(), "click open   ctrl+b → use keys");
    }

    #[test]
    fn a_list_that_is_too_long_scrolls_and_says_how() {
        let facts = facts(4, 30);
        let mut view = View::default();
        let screen = text(&view.draw(&facts, 40, 20));
        assert!(
            screen.contains("▼ ") && screen.contains("scroll: wheel"),
            "{screen}"
        );
        assert!(
            !screen.contains("▲") && !screen.contains("Message"),
            "{screen}"
        );
        view.on(Event::WheelDown);
        let screen = text(&view.draw(&facts, 40, 20));
        assert!(screen.contains("▲ 2 more"), "{screen}");
        // The keys move the selection, and the list follows it.
        view.focused = true;
        for _ in 0..40 {
            view.on(Event::Down);
        }
        let screen = text(&view.draw(&facts, 40, 20));
        assert!(
            screen.contains("▌030 Ticket") && !screen.contains("▼"),
            "{screen}"
        );
        assert!(screen.contains("enter open"), "{screen}");
        assert_eq!(
            view.on(Event::Enter),
            Some(Act::Open(Item::Ticket("030".into())))
        );
        for _ in 0..40 {
            view.on(Event::Up);
        }
        let screen = text(&view.draw(&facts, 40, 20));
        assert!(
            screen.contains("Agents") && screen.contains("▌ 0 main"),
            "{screen}"
        );
    }

    #[test]
    fn a_click_opens_the_item_in_this_row() {
        let facts = facts(2, 3);
        let mut view = View::default();
        let lines = view.draw(&facts, 56, 50);
        let row = |part: &str| lines.iter().position(|l| l.plain().contains(part));
        let mut click = |row: Option<usize>| view.on(Event::Click(row.unwrap()));
        let ticket = |n: &str| Some(Act::Click(Item::Ticket(n.into())));
        assert_eq!(click(row("Ticket 3")), ticket("003"));
        assert_eq!(click(row("waiting for you")), ticket("002"));
        let agent = Some(Act::Click(Item::Agent("dev".into())));
        assert_eq!(click(row("The work of dev")), agent);
        assert_eq!(click(row("Tickets")), None);
        assert_eq!(click(Some(49)), None);
        assert_eq!(view.on(Event::Leave), Some(Act::Leave));
    }

    #[test]
    fn a_state_has_a_color_that_shows_who_must_act() {
        assert_eq!(color("waiting for you"), YELLOW);
        assert_eq!(color("checking"), PURPLE);
        assert_eq!(color("publishing"), GREEN);
        assert_eq!(color("building"), BLUE);
        assert_eq!(color("new"), GRAY);
    }
}
