//! The list beside the main agent. It also delivers waiting messages and reports silent agents.
use crate::{
    agents::Card,
    mail::Kind,
    team::{Team, MAIN},
    tmux::{readable, tmux, Session},
};
use anyhow::{Context, Result};
use std::{
    io::{stdout, Write},
    thread::sleep,
    time::Duration,
};

/// Copilot asks this one time for each new folder. The user answered it for the main agent.
const TRUST: &str = "Do you trust the files in this folder?";

/// Local time as HH:MM.
pub fn clock(at: i64) -> String {
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&at, &mut t) };
    format!("{:02}:{:02}", t.tm_hour, t.tm_min)
}
fn cut(text: &str, width: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= width {
        return text.into();
    }
    let short: String = text.chars().take(width.saturating_sub(3)).collect();
    format!("{}...", short.trim_end())
}
fn bold(text: &str) -> String {
    format!("\x1b[1m{text}\x1b[0m")
}
fn dim(text: &str) -> String {
    format!("\x1b[2m{text}\x1b[0m")
}

/// Break a text into lines at its spaces. The last line shows if there is more.
fn wrap(text: &str, width: usize, most: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let full = lines.len() == most;
        match lines.last_mut() {
            Some(line) if full || line.chars().count() + word.chars().count() < width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.into()),
        }
    }
    lines.iter().map(|l| cut(l, width)).collect()
}

fn draw(team: &Team, cards: &[Card], prefix: &str, width: usize, height: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let column = cards.iter().map(|c| c.agent.name.len()).max().unwrap_or(0);
    let small = |text: &str| {
        let lines = wrap(text, width.saturating_sub(3), 2).into_iter();
        lines.map(|l| format!("   {}", dim(&l)))
    };
    for card in cards {
        let window = card.pane.as_ref().map_or("", |p| &p.window);
        let state = [Some(card.state()), card.credits()];
        let state = state.into_iter().flatten().collect::<Vec<_>>().join(", ");
        let name = format!("{:<column$}", card.agent.name);
        let state = cut(&state, width.saturating_sub(column + 5));
        lines.push(format!("{window:>2} {}  {state}", bold(&name)));
        for text in card.details() {
            lines.extend(small(&text));
        }
        lines.push(String::new());
    }
    let keys = [
        format!("{prefix} 0-9, or a click below: open an agent"),
        format!("{prefix} d: leave, the team continues"),
    ];
    // Tickets get up to two thirds of the free lines, and messages get the rest.
    let free = height.saturating_sub(lines.len() + keys.len() + 3);
    let tickets = team.tickets();
    let mut shown = Vec::new();
    for (i, t) in tickets.iter().enumerate() {
        let mut ticket = vec![cut(&t.head(), width)];
        ticket.extend(small(&t.title));
        if shown.len() + ticket.len() > free * 2 / 3 {
            shown.push(dim(&format!("and {} more", tickets.len() - i)));
            break;
        }
        shown.extend(ticket);
    }
    let mut free = free;
    if !shown.is_empty() {
        free = free.saturating_sub(shown.len() + 2);
        lines.push(bold("Tickets"));
        lines.append(&mut shown);
        lines.push(String::new());
    }
    let mut messages = Vec::new();
    for e in team.entries().iter().rev() {
        let action = if e.kind == Kind::Stop {
            "stopped"
        } else {
            "to"
        };
        let head = format!("{} {} {action} {}", clock(e.at), e.from, e.to);
        let mut message = vec![cut(&head, width)];
        message.extend(small(e.text.lines().next().unwrap_or_default()));
        if message.len() > free {
            break;
        }
        free -= message.len();
        messages.push(message);
    }
    if !messages.is_empty() {
        lines.push(bold("Messages"));
        lines.extend(messages.into_iter().rev().flatten());
    }
    lines.resize(height.saturating_sub(keys.len()), String::new());
    lines.extend(keys.iter().map(|k| dim(&cut(k, width))));
    lines
}

/// Answer the trust question, deliver messages, and report agents that stopped silently.
fn serve(team: &Team, session: &Session, cards: &[Card], patience: i64) -> Result<()> {
    for card in cards {
        let Some(pane) = card.pane.as_ref().filter(|p| !p.failed) else {
            continue;
        };
        let name = &card.agent.name;
        team.deliver(session, name)?;
        if name == MAIN {
            continue;
        }
        if card.screen.iter().any(|l| l.contains(TRUST)) {
            tmux(&["send-keys", "-t", &pane.id, "Enter"])?;
        } else if card.owes && card.waiting == 0 && pane.quiet >= patience {
            let text = readable(&card.screen);
            let lines: Vec<_> = text.lines().collect();
            let end = lines[lines.len().saturating_sub(20)..].join("\n");
            team.report_silence(session, name, &end)?;
        }
    }
    Ok(())
}
pub fn watch(team: &Team) -> Result<()> {
    let own = std::env::var("TMUX_PANE").context("this command runs beside the main agent")?;
    let prefix = tmux(&["show-options", "-gv", "prefix"])?.replace("C-", "ctrl+");
    let patience = std::env::var("BRIGADE_PATIENCE").ok();
    let patience = patience.and_then(|s| s.parse().ok()).unwrap_or(20);
    // A person can press ctrl+c here. The list must stay.
    unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let (mut last, mut window) = (Vec::new(), (0, 0));
    loop {
        let format = "#{window_width} #{window_panes} #{pane_width} #{pane_height}";
        let size = tmux(&["display-message", "-p", "-t", &own, format])?;
        let size: Vec<usize> = size.split(' ').filter_map(|n| n.parse().ok()).collect();
        let [total, panes, width, height] = size[..] else {
            anyhow::bail!("tmux did not tell the size of the list");
        };
        if (total, panes) != window {
            // Keep a useful width when the terminal of the user or the main agent changes.
            let columns = (total / 3).clamp(30, 56).to_string();
            tmux(&["resize-pane", "-t", &own, "-x", &columns])?;
            window = (total, panes);
            continue;
        }
        let cards = team.cards()?;
        let mut lines = draw(team, &cards, &prefix, width, height);
        if let Some(session) = Session::find(team)? {
            if cards.iter().all(|c| c.pane.is_none()) {
                // The user left the main agent, and nobody else works.
                tmux(&["kill-session", "-t", &format!("={}", session.name)])?;
            }
            if let Err(problem) = serve(team, &session, &cards, patience) {
                let place = lines.len().saturating_sub(4);
                lines.splice(place.., wrap(&format!("Problem: {problem:#}"), width, 4));
            }
        }
        if lines != last {
            print!("\x1b[?25l\x1b[H\x1b[2J{}", lines.join("\r\n"));
            stdout().flush()?;
            last = lines;
        }
        sleep(Duration::from_secs(1));
    }
}
