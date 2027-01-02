//! A ticket as a page for a person. The list opens it above the other windows. A person can answer
//! a question there.
use crate::{
    board::color,
    credits::aic,
    project::Project,
    term::{wrap, Event, Line, Screen, CODE, CORE},
    tickets::{State, Ticket},
};
use anyhow::Result;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Plain,
    Bold,
    Code,
}
/// The words of a text with their style. The signs of Markdown go away.
fn words(text: &str) -> Vec<(Kind, String)> {
    let (mut words, mut word) = (Vec::new(), String::new());
    let (mut bold, mut code) = (false, false);
    let mut kind = Kind::Plain;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("**") && !code {
            bold = !bold;
            rest = &rest[2..];
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            '`' => code = !code,
            c if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push((kind, std::mem::take(&mut word)));
                }
            }
            c => {
                if word.is_empty() {
                    kind = match (code, bold) {
                        (true, _) => Kind::Code,
                        (_, true) => Kind::Bold,
                        _ => Kind::Plain,
                    };
                }
                word.push(c);
            }
        }
    }
    if !word.is_empty() {
        words.push((kind, word));
    }
    words
}
/// A paragraph with a first part, for example the sign of a list. The next lines start below its
/// text.
fn paragraph(first: &str, text: &str, width: usize) -> Vec<Line> {
    let place = first.chars().count();
    let mut lines = vec![Line::default().text(first)];
    let mut empty = true;
    for (kind, word) in words(text) {
        let mut line = lines.pop().unwrap_or_default();
        let wide = crate::term::columns(&word);
        if !empty && line.width() + 1 + wide > width {
            lines.push(line);
            line = Line::default().text(" ".repeat(place));
            empty = true;
        }
        if !empty {
            line = line.text(" ");
        }
        lines.push(match kind {
            Kind::Plain => line.text(word),
            Kind::Bold => line.bold(word),
            Kind::Code => line.color(CODE, word),
        });
        empty = false;
    }
    lines.into_iter().map(|l| l.cut(width)).collect()
}
/// The sign of a list item and its text.
fn item(line: &str) -> Option<(String, &str)> {
    let text = line.trim_start();
    let indent = " ".repeat(line.len() - text.len());
    if let Some(text) = text.strip_prefix("- ").or(text.strip_prefix("* ")) {
        return Some((format!("{indent}• "), text));
    }
    let (number, text) = text.split_once(". ")?;
    let short = !number.is_empty() && number.len() < 4;
    let number = Some(number).filter(|n| short && n.bytes().all(|b| b.is_ascii_digit()))?;
    Some((format!("{indent}{number}. "), text))
}
fn page(ticket: &Ticket, credits: f64, width: usize) -> Vec<Line> {
    let mut lines = vec![Line::default()];
    let title = wrap(&ticket.title, width, 4).into_iter();
    lines.extend(title.map(|l| Line::default().bold(l)));
    let state = Line::default().label(color(ticket.state), ticket.state.name());
    let mut facts = Vec::new();
    facts.extend(Some(&ticket.folder).filter(|f| *f != ".").cloned());
    if !ticket.after.is_empty() {
        facts.push(format!("after {}", ticket.after.join(", ")));
    }
    facts.extend((credits >= 0.05).then(|| aic(credits)));
    let facts = facts.iter().map(|f| format!("  {f}"));
    lines.push(state.dim(facts.collect::<String>()).cut(width));
    lines.push(Line::default());
    let mut code = false;
    for line in ticket.text.lines() {
        let line = line.trim_end();
        let empty = lines.last().is_some_and(|l| l.width() == 0);
        if line.trim_start().starts_with("```") {
            code = !code;
        } else if code {
            lines.push(Line::default().dim(format!("  {line}")).cut(width));
        } else if line.trim().is_empty() {
            if !empty {
                lines.push(Line::default());
            }
        } else if line.starts_with('#') {
            if !empty {
                lines.push(Line::default());
            }
            let text = line.trim_start_matches('#').trim();
            lines.push(Line::default().title(text).cut(width));
        } else if line.starts_with('|') {
            let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
            let rule = cells.iter().all(|c| c.bytes().all(|b| b"-: ".contains(&b)));
            if !rule {
                lines.extend(paragraph("  ", &cells.join("  │  "), width));
            }
        } else if let Some((sign, text)) = item(line) {
            lines.extend(paragraph(&sign, text, width));
        } else {
            lines.extend(paragraph("", line.trim(), width));
        }
    }
    lines
}

/// The lines below the text of a page: a free line, and the keys. A question also has a line for
/// the answer and a free line.
fn foot(ticket: &Ticket) -> usize {
    if ticket.state == State::Asks {
        4
    } else {
        2
    }
}
/// The end of a text that is longer than its line.
fn tail(text: &str, width: usize) -> String {
    let mut start = text;
    while crate::term::columns(start) > width {
        start = start.char_indices().nth(1).map_or("", |(i, _)| &start[i..]);
    }
    start.into()
}

impl Project {
    /// The rows that a ticket needs for all of its text.
    pub fn page_height(&self, number: &str, width: usize) -> Result<usize> {
        let ticket = self.ticket(number)?;
        Ok(page(&ticket, 1.0, width.saturating_sub(4)).len() + foot(&ticket))
    }
    /// Show a ticket until the person closes it. A change of the file is visible at once.
    pub fn show_page(&self, number: &str) -> Result<()> {
        let mut screen = Screen::open()?;
        let (mut top, mut answer, mut said) = (0, String::new(), String::new());
        let mut first = true;
        loop {
            let ticket = self.ticket(number)?;
            screen.writes = ticket.state == State::Asks;
            let (width, height) = screen.size();
            let lines = page(
                &ticket,
                self.credits(&ticket.number),
                width.saturating_sub(4),
            );
            let space = height.saturating_sub(foot(&ticket));
            let end = lines.len().saturating_sub(space);
            // The question and the result are the last parts of a ticket.
            if std::mem::take(&mut first) && matches!(ticket.state, State::Asks | State::Done) {
                top = end;
            }
            top = top.min(end);
            let visible = lines.into_iter().skip(top).take(space);
            let mut shown: Vec<_> = visible
                .map(|l| Line::default().text("  ").join(l))
                .collect();
            shown.resize(space + 1, Line::default());
            if screen.writes {
                let line = Line::default().text("  ").color(CORE, "❯ ");
                let text = tail(&answer, width.saturating_sub(7));
                let line = if answer.is_empty() {
                    line.text("▏").dim("your answer")
                } else {
                    line.text(text).text("▏")
                };
                shown.push(line.cut(width));
                shown.push(Line::default());
            }
            shown.push(keys(&ticket, answer.is_empty(), &said, end, top, width));
            screen.show(&shown)?;
            let far = space.saturating_sub(2).max(1);
            for event in screen.events(Duration::from_secs(1))? {
                let done = match (event, ticket.state) {
                    (Event::Leave, _) => return Ok(()),
                    (Event::Enter, State::Asks) => self.answer(number, &answer),
                    (Event::Enter | Event::Key('s'), State::Draft) => self.ready(number),
                    (Event::Key('x'), State::Draft) => self.drop_ticket(number),
                    (Event::Enter, _) => return Ok(()),
                    (Event::Key(c), State::Asks) => {
                        answer.push(c);
                        continue;
                    }
                    (Event::Back, State::Asks) => {
                        answer.pop();
                        continue;
                    }
                    (event, _) => {
                        top = match event {
                            Event::Up => top.saturating_sub(1),
                            Event::Down => top + 1,
                            Event::PageUp => top.saturating_sub(far),
                            Event::PageDown => top + far,
                            Event::WheelUp => top.saturating_sub(3),
                            Event::WheelDown => top + 3,
                            _ => top,
                        }
                        .min(end);
                        continue;
                    }
                };
                match done {
                    Ok(_) => return Ok(()),
                    Err(error) => said = format!("{error:#}"),
                }
            }
        }
    }
}
/// What a person can do here.
fn keys(ticket: &Ticket, empty: bool, said: &str, end: usize, top: usize, width: usize) -> Line {
    let mut keys = Line::default().text("  ");
    if !said.is_empty() {
        return keys.color(CORE, said).cut(width);
    }
    let own: &[(&str, &str)] = match ticket.state {
        State::Asks if empty => &[("enter", "accept the recommendation")],
        State::Asks => &[("enter", "send")],
        State::Draft => &[("enter", "start"), ("x", "drop")],
        _ => &[],
    };
    for (key, does) in own {
        keys = keys.bold(*key).dim(format!(" {does}   "));
    }
    if end > 0 {
        keys = keys.bold("↑ ↓").dim(" scroll   ");
    }
    let place = match top * 100 / end.max(1) {
        _ if end == 0 => String::new(),
        percent => format!("{percent} %  "),
    };
    keys.bold("esc")
        .dim(" close")
        .right(Line::default().dim(place), width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_is_a_readable_page() {
        let text = "## Request\nFix **the balance** of `May` in all of the months.\n\n- One long item of a list that needs two lines\n1. First\n\n| Month | Balance |\n|---|---|\n| May | 10.00 |\n```\nlet a = 1;\n```\n";
        let ticket = Ticket {
            title: "Fix the balance".into(),
            state: State::Working,
            folder: "web".into(),
            text: text.into(),
            ..Ticket::default()
        };
        let text: Vec<_> = page(&ticket, 8.1, 30).iter().map(Line::plain).collect();
        assert_eq!(
            text,
            [
                "",
                "Fix the balance",
                " working   web  8.1 AIC",
                "",
                "Request",
                "Fix the balance of May in all",
                "of the months.",
                "",
                "• One long item of a list that",
                "  needs two lines",
                "1. First",
                "",
                "  Month │ Balance",
                "  May │ 10.00",
                "  let a = 1;",
            ]
        );
        assert_eq!(tail("a long answer", 6), "answer");
    }
}
