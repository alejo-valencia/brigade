//! The list beside the user's session: the whole queue at one look. It selects how much text it
//! shows, so that everything fits. Only if its shortest form is too long, it scrolls.
use crate::{
    board::{Board, Card, Section},
    credits::aic,
    term::{wrap, Event, Line, CORE, RED, YELLOW},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Open a ticket with the keyboard.
    Open(String),
    /// Open a ticket with the mouse. The user's session gets the keyboard back.
    Click(String),
    /// Give the keyboard back to the user's session.
    Leave,
}
/// Lines that belong together, and the ticket that a click on them opens.
type Block = (Option<String>, Vec<Line>);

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
/// How many lines a ticket gets for its title and for its text.
fn space(section: Section, room: usize) -> (usize, usize) {
    match (section, room) {
        (Section::Needs, 3..) => (2, 6),
        (Section::Needs, 2) => (2, 3),
        (Section::Needs, 1) => (1, 1),
        (_, 3..) => (2, 2),
        (_, 2) => (1, 1),
        _ => (1, 0),
    }
}
fn ticket(card: &Card, room: usize, width: usize) -> Vec<Line> {
    let (most, rows) = space(card.section, room);
    let place = card.number.chars().count() + 1;
    let inner = width.saturating_sub(place);
    let indent = || Line::default().text(" ".repeat(place));
    // The next look is long, so it is in the text if there is a text.
    let later = card.section == Section::Waiting && rows > 0;
    let mut facts = vec![card.time.clone()];
    facts.retain(|_| !later);
    facts.extend((card.credits >= 0.05).then(|| aic(card.credits)));
    // The order of the queue is a fact about a ticket, and not a text.
    let short = card.section == Section::Next;
    facts.extend(short.then(|| card.text.clone()));
    facts.retain(|f| !f.is_empty());
    let right = Line::default().dim(facts.join("  "));
    let free = match right.width() {
        0 => inner,
        used => inner.saturating_sub(used + 1),
    };
    let mut title = wrap(&card.title, free, most).into_iter();
    let first = title.next().unwrap_or_default();
    let number = Line::default().bold(card.number.clone()).text(" ");
    let first = if card.section == Section::Done {
        number.text(first)
    } else {
        number.bold(first)
    };
    let mut lines = vec![if right.width() == 0 {
        first
    } else {
        first.right(right, width)
    }];
    lines.extend(title.map(|l| match card.section {
        Section::Done => indent().text(l),
        _ => indent().bold(l),
    }));
    if rows == 0 || short {
        return lines;
    }
    let text = match card.time.as_str() {
        // The start of a text is always visible.
        time if later && !time.is_empty() => format!("{time}: {}", card.text),
        _ => card.text.clone(),
    };
    let text = wrap(&text, inner, rows).into_iter();
    lines.extend(text.map(|l| match card.section {
        Section::Needs => indent().text(l),
        _ => indent().dim(l),
    }));
    if let Some(recommend) = card.recommend.as_ref().filter(|_| room > 1) {
        let text = wrap(&format!("Recommended: {recommend}"), inner, rows - 1);
        lines.extend(text.into_iter().map(|l| indent().color(YELLOW, l)));
    }
    lines
}
/// The list in one of five forms, from 4 (much space) to 0 (the shortest one).
fn blocks(board: &Board, room: usize, width: usize) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let gap = |blocks: &mut Vec<Block>| blocks.push((None, vec![Line::default()]));
    if room > 1 {
        gap(&mut blocks);
    }
    if let Some(problem) = &board.problem {
        let text = wrap(problem, width, 3).into_iter();
        let mut lines = vec![Line::default().label(RED, "problem")];
        lines.extend(text.map(|l| Line::default().text(l)));
        blocks.push((None, lines));
        gap(&mut blocks);
    }
    let mut total = Some(board.credits).filter(|c| *c >= 0.05);
    let mut before = false;
    for section in Section::ALL {
        let count = board.count(section);
        if count == 0 {
            continue;
        }
        if before && room > 0 {
            gap(&mut blocks);
        }
        before = true;
        let mut right = match section {
            Section::Working => format!("{count} of {}", board.slots),
            _ => count.to_string(),
        };
        if let Some(credits) = total.take() {
            right.push_str(&format!(" · total {}", aic(credits)));
        }
        blocks.push((None, vec![header(section.title(), &right, width)]));
        // Old results are not important, and the header has their number.
        let most = match section {
            Section::Done => [0, 3, 5, 5, 8][room],
            _ => usize::MAX,
        };
        let cards = board.cards.iter().filter(|c| c.section == section);
        for card in cards.take(most) {
            if room == 4 {
                gap(&mut blocks);
            }
            blocks.push((Some(card.number.clone()), ticket(card, room, width)));
        }
    }
    if !before {
        let text = [
            "No tickets yet.",
            "",
            "Write to main what you want: one thing or a long list. It becomes tickets here, and the work starts.",
        ];
        let lines = text.iter().flat_map(|t| match wrap(t, width, 6) {
            empty if empty.is_empty() => vec![String::new()],
            lines => lines,
        });
        let lines = lines.map(|l| Line::default().dim(l)).collect();
        blocks.push((None, lines));
    }
    blocks
}

/// The state of the list: what is selected, and how far it is scrolled.
#[derive(Debug, Default)]
pub struct View {
    /// The list has the keyboard.
    pub focused: bool,
    /// The user's session is open beside the list, or in another window.
    pub main: bool,
    /// The tmux prefix, for example `ctrl+b`.
    pub prefix: String,
    /// A short answer to the last action, in the place of the keys, and the seconds that it stays.
    note: Option<(String, u8)>,
    selected: usize,
    top: usize,
    /// Move the selected ticket into view.
    follow: bool,
    /// The tickets that this form shows, from top to bottom.
    items: Vec<String>,
    /// The ticket in each row of the screen.
    rows: Vec<Option<String>>,
}
impl View {
    pub fn draw(&mut self, board: &Board, width: usize, height: usize) -> Vec<Line> {
        // One column at each side stays free. The left one shows what is selected.
        let inner = width.saturating_sub(2).max(10);
        let space = height.saturating_sub(2);
        let lines = |room| {
            let mut lines: Vec<(Option<String>, Line)> = Vec::new();
            for (item, block) in blocks(board, room, inner) {
                lines.extend(block.into_iter().map(|line| (item.clone(), line)));
            }
            lines
        };
        let mut forms = (0..=4).rev().map(lines);
        let form = forms.find(|lines| lines.len() <= space);
        let mut lines = form.unwrap_or_else(|| lines(0));
        self.items = lines.iter().filter_map(|l| l.0.clone()).collect();
        self.items.dedup();
        self.selected = self.selected.min(self.items.len().saturating_sub(1));
        let selected = self.items.get(self.selected).cloned();
        let over = lines.len().saturating_sub(space);
        if std::mem::take(&mut self.follow) {
            let mine = |(item, _): &(Option<String>, Line)| item.is_some() && *item == selected;
            let first = lines.iter().position(mine).unwrap_or(self.top);
            let last = lines.iter().rposition(mine).unwrap_or(self.top);
            // The first ticket brings the header into view too.
            let first = if self.selected == 0 { 0 } else { first };
            self.top = self.top.min(first).max((last + 1).saturating_sub(space));
        }
        self.top = self.top.min(over);
        lines.drain(..self.top);
        lines.truncate(space);
        self.rows = lines.iter().map(|(item, _)| item.clone()).collect();
        let edge = |(item, line): (Option<String>, Line)| {
            let mine = self.focused && item.is_some() && item == selected;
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
        screen.push(self.keys(width).cut(width));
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
    fn keys(&self, width: usize) -> Line {
        let line = Line::default().text(" ");
        if let Some(note) = &self.note {
            return line.color(CORE, note.0.clone());
        }
        let enter = format!("{} →", self.prefix);
        let keys: &[(&str, &str)] = match (self.main, self.focused) {
            _ if self.items.is_empty() && self.main => &[],
            (true, true) => &[("↑ ↓", "select"), ("enter", "open"), ("esc", "back")],
            (true, false) => &[("click", "open"), (&enter, "use keys")],
            (false, _) => &[
                ("↑ ↓", "select"),
                ("enter", "open"),
                ("m", "main"),
                ("esc", "leave"),
            ],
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
                let number = self.rows.get(row)?.clone()?;
                self.selected = self.items.iter().position(|i| *i == number)?;
                return Some(Act::Click(number));
            }
            Event::Key(_) | Event::Back => return None,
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

    fn card(number: usize, section: Section) -> Card {
        let asks = section == Section::Needs;
        Card {
            number: format!("{number:03}"),
            title: format!("Ticket {number} has a title that is longer than one line of the list"),
            section,
            text: match section {
                Section::Needs => "Which currency must the settings show?".into(),
                Section::Waiting => "GitHub billing is locked".into(),
                Section::Next => "after 003".into(),
                Section::Done => "The total of May is correct".into(),
                _ => String::new(),
            },
            recommend: asks.then(|| "The currency of the phone".into()),
            time: match section {
                Section::Working => "12m".into(),
                Section::Waiting => "next look 10:45".into(),
                _ => String::new(),
            },
            credits: 8.0,
        }
    }
    fn board(next: usize) -> Board {
        use Section::*;
        let first = [Needs, Working, Working, Waiting];
        let cards = first.into_iter().chain(vec![Next; next]);
        let cards = cards.chain([Drafts]).chain([Done; 12]);
        let cards = cards.enumerate().map(|(i, section)| card(i + 1, section));
        Board {
            cards: cards.collect(),
            credits: 16483.2,
            slots: 3,
            problem: None,
        }
    }
    fn view() -> View {
        View {
            main: true,
            prefix: "ctrl+b".into(),
            ..View::default()
        }
    }
    fn text(lines: &[Line]) -> String {
        lines.iter().map(|l| l.plain() + "\n").collect()
    }

    #[test]
    fn everything_that_is_open_fits_with_less_text_in_less_space() {
        let board = board(3);
        let mut before = usize::MAX;
        for height in [90, 60, 40, 30, 24, 18] {
            let lines = view().draw(&board, 56, height);
            let screen = text(&lines);
            assert_eq!(lines.len(), height, "{screen}");
            assert!(lines.iter().all(|l| l.width() <= 56), "{screen}");
            for card in board.cards.iter().filter(|c| c.section != Section::Done) {
                let head = format!(" {} Ticket", card.number);
                assert!(screen.contains(&head), "{head} in {height}:\n{screen}");
            }
            assert!(
                screen.contains("Done ") && screen.contains("─ 12\n"),
                "{screen}"
            );
            assert!(!screen.contains("more"), "{height}:\n{screen}");
            let used = screen.lines().filter(|l| !l.trim().is_empty()).count();
            assert!(used <= before, "{height}:\n{screen}");
            before = used;
        }
        let roomy = text(&view().draw(&board, 56, 90));
        for part in [
            "Needs you ─",
            "─ 1 · total 16,483 AIC\n",
            "     Which currency must the settings show?\n     Recommended: The currency of the phone\n",
            "─ 2 of 3\n",
            "12m  8.0 AIC\n",
            "     next look 10:45: GitHub billing is locked\n",
            "after 003\n",
            "     The total of May is correct\n",
            " click open   ctrl+b → use keys",
        ] {
            assert!(roomy.contains(part), "{part:?} is missing in\n{roomy}");
        }
    }

    #[test]
    fn a_new_workspace_says_what_to_do() {
        let screen = text(&view().draw(&Board::default(), 56, 20));
        assert!(screen.contains("Write to main what you want"), "{screen}");
        assert!(!screen.contains("click"), "{screen}");
    }

    #[test]
    fn a_list_that_is_too_long_scrolls_and_says_how() {
        let board = board(30);
        let mut view = view();
        let screen = text(&view.draw(&board, 40, 20));
        assert!(
            screen.contains("▼ ") && screen.contains("scroll: wheel"),
            "{screen}"
        );
        assert!(!screen.contains("▲"), "{screen}");
        view.on(Event::WheelDown);
        let screen = text(&view.draw(&board, 40, 20));
        assert!(screen.contains("▲ 2 more"), "{screen}");
        // The keys move the selection, and the list follows it.
        view.focused = true;
        for _ in 0..40 {
            view.on(Event::Down);
        }
        let screen = text(&view.draw(&board, 40, 20));
        assert!(screen.contains("▌035 Ticket"), "{screen}");
        assert!(screen.contains("enter open"), "{screen}");
        assert_eq!(view.on(Event::Enter), Some(Act::Open("035".into())));
        for _ in 0..40 {
            view.on(Event::Up);
        }
        let screen = text(&view.draw(&board, 40, 20));
        assert!(
            screen.contains("Needs you") && screen.contains("▌001"),
            "{screen}"
        );
    }

    #[test]
    fn a_click_opens_the_ticket_in_this_row() {
        let board = board(3);
        let mut view = view();
        let lines = view.draw(&board, 56, 90);
        let row = |part: &str| lines.iter().position(|l| l.plain().contains(part));
        let mut click = |row: Option<usize>| view.on(Event::Click(row.unwrap()));
        let ticket = |n: &str| Some(Act::Click(n.into()));
        assert_eq!(click(row("002 Ticket")), ticket("002"));
        assert_eq!(click(row("Recommended")), ticket("001"));
        assert_eq!(click(row("billing")), ticket("004"));
        assert_eq!(click(row("Waiting")), None);
        assert_eq!(click(Some(89)), None);
        assert_eq!(view.on(Event::Leave), Some(Act::Leave));
    }
}
