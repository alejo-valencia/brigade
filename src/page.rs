//! A ticket as a page for a person. The list opens it above the other windows.
use crate::{
    team::Team,
    term::{wrap, Event, Line, Screen, CODE},
    tickets::Ticket,
    view::color,
};
use anyhow::{Context, Result};
use std::{fs, time::Duration};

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
fn page(number: &str, file: &str, width: usize) -> Vec<Line> {
    let ticket = Ticket::parse(&format!("{number}-"), file);
    let mut lines = vec![Line::default()];
    let title = wrap(&ticket.title, width, 4).into_iter();
    lines.extend(title.map(|l| Line::default().bold(l)));
    let state = Line::default().label(color(&ticket.state), &ticket.state);
    lines.push(state.dim(format!("  {}", ticket.agent)));
    let text = file.trim_start();
    let body = text.strip_prefix("---").and_then(|t| t.split_once("\n---"));
    let mut code = false;
    for line in body.map_or(text, |(_, body)| body).lines() {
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

/// The lines below the text of a page: a free line and the keys.
const FOOT: usize = 2;

impl Team {
    /// The rows that a ticket needs for all of its text.
    pub fn ticket_height(&self, number: &str, width: usize) -> Result<usize> {
        let file = self.ticket_file(number);
        let file = file.with_context(|| format!("there is no ticket {number}"))?;
        let lines = page(number, &fs::read_to_string(file)?, width.saturating_sub(4));
        Ok(lines.len() + FOOT)
    }
    /// Show an open ticket until the person closes it. A change of the file is visible at once.
    pub fn show_ticket(&self, number: &str) -> Result<()> {
        let file = self.ticket_file(number);
        let file = file.with_context(|| format!("there is no ticket {number}"))?;
        let mut screen = Screen::open()?;
        let mut top = 0;
        loop {
            let (width, height) = screen.size();
            let lines = page(number, &fs::read_to_string(&file)?, width.saturating_sub(4));
            let space = height.saturating_sub(FOOT);
            let end = lines.len().saturating_sub(space);
            top = top.min(end);
            let visible = lines.into_iter().skip(top).take(space);
            let mut shown: Vec<_> = visible
                .map(|l| Line::default().text("  ").join(l))
                .collect();
            shown.resize(height.saturating_sub(1), Line::default());
            let keys = Line::default().text("  ");
            let keys = if end == 0 {
                keys
            } else {
                keys.bold("wheel").dim(" or ").bold("↑ ↓").dim(" scroll   ")
            };
            let place = match top * 100 / end.max(1) {
                _ if end == 0 => String::new(),
                percent => format!("{percent} %  "),
            };
            let keys = keys.bold("esc").dim(" close");
            shown.push(keys.right(Line::default().dim(place), width));
            screen.show(&shown)?;
            let far = space.saturating_sub(2).max(1);
            for event in screen.events(Duration::from_secs(1))? {
                top = match event {
                    Event::Up => top.saturating_sub(1),
                    Event::Down => top + 1,
                    Event::PageUp => top.saturating_sub(far),
                    Event::PageDown => top + far,
                    Event::WheelUp => top.saturating_sub(3),
                    Event::WheelDown => top + 3,
                    Event::Click(_) => top,
                    Event::Enter | Event::Leave => return Ok(()),
                }
                .min(end);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_is_a_readable_page() {
        let file = "---\ntitle: Fix the balance\nstate: building\nagent: dev\n---\n## Request\nFix **the balance** of `May` in all of the months.\n\n- One long item of a list that needs two lines\n1. First\n\n| Month | Balance |\n|---|---|\n| May | 10.00 |\n```\nlet a = 1;\n```\n";
        let text: Vec<_> = page("014", file, 30).iter().map(Line::plain).collect();
        assert_eq!(
            text,
            [
                "",
                "Fix the balance",
                " building   dev",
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
    }
}
