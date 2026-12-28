use anyhow::{ensure, Context, Result};
use brigade_core::{
    config::{Agent, Workspace},
    store::{Card, QaOutcome},
};
use brigade_runtime::ipc::{call, Request};
use crossterm::{
    cursor::Show,
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Modifier, Style},
    widgets::{Block, List, ListItem, ListState, Paragraph, Wrap},
    Terminal,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, IsTerminal, Stdout},
    time::Duration,
};

#[derive(Deserialize)]
struct Board {
    agents: BTreeMap<String, Agent>,
    tasks: Vec<Card>,
    live: BTreeMap<i64, Value>,
    alert: Option<String>,
}
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}
/// A finished QA task shows what it decided. "Done" alone hides a failed check.
fn state(c: &Card) -> String {
    match c.verdict {
        Some(QaOutcome::Pass) => "QA pass".into(),
        Some(QaOutcome::Fail) => "QA FAIL".into(),
        Some(QaOutcome::Blocked) => "QA blocked".into(),
        None => format!("{:?}", c.task.state),
    }
}
fn row(c: &Card) -> String {
    let t = &c.task;
    format!(
        "{:<5} {:<11} {:<16} {:<10} {:<16} {}",
        t.id,
        state(c),
        t.agent,
        t.repo.as_deref().unwrap_or("-"),
        c.model.as_deref().unwrap_or("-"),
        clean(&t.title)
    )
}
const COLUMNS: &str = "ID    STATE       AGENT            REPO       MODEL            GOAL";
pub fn print_status(v: Value) -> Result<()> {
    let b: Board = serde_json::from_value(v)?;
    println!(
        "Agents: {}",
        b.agents.keys().cloned().collect::<Vec<_>>().join(", ")
    );
    if b.tasks.is_empty() {
        println!("No tasks. Use `brigade ask` or `brigade add`.");
    } else {
        println!("{COLUMNS}");
        for t in &b.tasks {
            println!("{}", row(t));
        }
    }
    if let Some(alert) = &b.alert {
        println!("\nSTOPPED: {alert}");
    }
    let waiting = b
        .tasks
        .iter()
        .filter_map(|c| Some((c, c.needs_you.as_ref()?)));
    for (i, (card, need)) in waiting.enumerate() {
        if i == 0 {
            println!("\nNEEDS YOU");
        }
        println!("{:<5} {}", card.task.id, clean(need));
    }
    Ok(())
}
pub fn resolve_live(ws: &Workspace, agent: &str) -> Result<i64> {
    if let Ok(id) = agent.parse() {
        return Ok(id);
    }
    let b: Board = serde_json::from_value(call(ws, Request::Status)?)?;
    b.tasks
        .iter()
        .map(|c| &c.task)
        .find(|t| t.agent == agent && b.live.contains_key(&t.id))
        .map(|t| t.id)
        .context("agent has no live session")
}
type Term = Terminal<CrosstermBackend<Stdout>>;
struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
    }
}
fn terminal() -> Result<(Guard, Term)> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "interactive terminal required; use `brigade status --json` for scripts"
    );
    enable_raw_mode()?;
    let guard = Guard;
    execute!(io::stdout(), EnterAlternateScreen)?;
    Ok((guard, Terminal::new(CrosstermBackend::new(io::stdout()))?))
}
fn lease(ws: &Workspace, id: i64, cols: u16, rows: u16) -> Result<String> {
    Ok(call(
        ws,
        Request::Attach {
            task: id,
            cols,
            rows,
        },
    )?["lease"]
        .as_str()
        .context("missing keyboard lease")?
        .into())
}
pub fn one_line(ws: &Workspace, id: i64, text: &str) -> Result<()> {
    let lease = lease(ws, id, 140, 50)?;
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(b'\r');
    let res = call(
        ws,
        Request::Input {
            task: id,
            lease: lease.clone(),
            bytes,
        },
    );
    let detached = call(ws, Request::Detach { task: id, lease });
    res?;
    if let Err(e) = detached {
        if is_live(ws, id)? {
            return Err(e);
        }
    }
    Ok(())
}
fn is_live(ws: &Workspace, id: i64) -> Result<bool> {
    let b: Board = serde_json::from_value(call(ws, Request::Status)?)?;
    Ok(b.live.contains_key(&id))
}
pub fn attached(ws: &Workspace, id: i64) -> Result<()> {
    let (_guard, mut terminal) = terminal()?;
    session(ws, id, &mut terminal)
}
fn key_bytes(k: KeyEvent) -> Vec<u8> {
    if k.kind == KeyEventKind::Release {
        return vec![];
    }
    let mut data = match k.code {
        // On Unix crossterm decodes the raw Ctrl+] byte (0x1d) as Ctrl+5.
        #[cfg(unix)]
        KeyCode::Char('5') if k.modifiers == KeyModifiers::CONTROL => vec![0x1d],
        KeyCode::Char(c) if k.modifiers.contains(KeyModifiers::CONTROL) && c.is_ascii() => {
            vec![(c.to_ascii_uppercase() as u8) & 31]
        }
        KeyCode::Char(c) => c.to_string().into_bytes(),
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Backspace => vec![127],
        KeyCode::Tab => vec![b'\t'],
        KeyCode::Esc => vec![27],
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        _ => vec![],
    };
    if k.modifiers.contains(KeyModifiers::ALT) && !data.is_empty() {
        data.insert(0, 27);
    }
    data
}

fn session(ws: &Workspace, id: i64, term: &mut Term) -> Result<()> {
    let sz = term.size()?;
    let lease = lease(ws, id, sz.width, sz.height.saturating_sub(1))?;
    let result = (|| -> Result<()> {
        loop {
            let sz = term.size()?;
            let frame = call(
                ws,
                Request::Screen {
                    task: id,
                    lease: lease.clone(),
                    cols: sz.width,
                    rows: sz.height.saturating_sub(1),
                },
            )?;
            let text = frame["screen"].as_str().context("missing screen")?;
            let cursor: Option<(u16, u16)> = serde_json::from_value(frame["cursor"].clone())?;
            term.draw(|f| {
                let a =
                    Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(f.area());
                f.render_widget(Paragraph::new(text), a[0]);
                if let Some((y, x)) = cursor {
                    if x < a[0].width && y < a[0].height {
                        f.set_cursor_position((x, y));
                    }
                }
                f.render_widget(
                    Paragraph::new(format!("Task {id} | You have the keyboard | Ctrl+] detach")),
                    a[1],
                );
            })?;
            if event::poll(Duration::from_millis(70))? {
                let bytes = match event::read()? {
                    Event::Key(k)
                        if k.kind != KeyEventKind::Release
                            && k.code == KeyCode::Char(']')
                            && k.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        break
                    }
                    Event::Key(k) => key_bytes(k),
                    Event::Paste(s) => s.into_bytes(),
                    _ => vec![],
                };
                if bytes == [29] {
                    break;
                }
                for chunk in bytes.chunks(8192) {
                    call(
                        ws,
                        Request::Input {
                            task: id,
                            lease: lease.clone(),
                            bytes: chunk.into(),
                        },
                    )?;
                }
            }
        }
        Ok(())
    })();
    let release = call(ws, Request::Detach { task: id, lease });
    // Closing the PTY during submit/cancel also releases the lease.
    if (result.is_err() || release.is_err()) && !is_live(ws, id)? {
        return Ok(());
    }
    result?;
    release?;
    Ok(())
}
enum Prompt {
    Goal,
    Cancel(i64),
}
fn read_board(mut read: impl FnMut() -> Result<Value>) -> Result<(Board, bool)> {
    for attempt in 0..3 {
        match read() {
            Ok(v) => return Ok((serde_json::from_value(v)?, attempt != 0)),
            Err(e)
                if attempt < 2
                    && e.chain().any(|cause| {
                        cause.downcast_ref::<io::Error>().is_some_and(|io| {
                            matches!(
                                io.kind(),
                                io::ErrorKind::UnexpectedEof
                                    | io::ErrorKind::WouldBlock
                                    | io::ErrorKind::TimedOut
                                    | io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::BrokenPipe
                            )
                        })
                    }) =>
            {
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("the final read returns its result")
}
pub fn board(ws: &Workspace) -> Result<()> {
    let (_guard, mut term) = terminal()?;
    let mut selected = None;
    let mut notice = String::new();
    let mut edit: Option<(Prompt, String)> = None;
    loop {
        let (board, recovered) = read_board(|| call(ws, Request::Status))?;
        if recovered {
            notice = "Status connection interrupted; board refreshed.".into();
        }
        let pos = board
            .tasks
            .iter()
            .position(|c| Some(c.task.id) == selected)
            .unwrap_or(0);
        selected = board.tasks.get(pos).map(|c| c.task.id);
        let mut state = ListState::default().with_selected(selected.map(|_| pos));
        term.draw(|f|{
            let a=Layout::vertical([Constraint::Length(3),Constraint::Min(3),Constraint::Length(3),Constraint::Length(2)]).split(f.area());
            let agents=board.agents.iter().map(|(id,agent)|{
                let state=if board.tasks.iter().any(|c|&c.task.agent==id && board.live.contains_key(&c.task.id)){"live"}else{"idle"};
                format!("{}/{} ({state})",agent.team,id)
            }).collect::<Vec<_>>().join("   ");
            f.render_widget(Paragraph::new(agents).wrap(Wrap{trim:false}).block(Block::default().title("Brigade | teams and agents")),a[0]);
            if board.tasks.is_empty(){f.render_widget(Paragraph::new("No tasks yet. Press a to give the Master Agent a goal."),a[1]);}
            else{let items=board.tasks.iter().map(|t|ListItem::new(row(t))).collect::<Vec<_>>();
                f.render_stateful_widget(List::new(items).block(Block::default().title(COLUMNS)).highlight_style(Style::default().add_modifier(Modifier::REVERSED)),a[1],&mut state);}
            let detail=if notice.is_empty(){
                board.tasks.get(pos).map(|c|{
                    let t=&c.task;
                    let preview=board.live.get(&t.id).and_then(|v|v["preview"].as_str()).unwrap_or("");
                    let next=c.needs_you.as_deref().map(|n|format!("Needs you: {n}")).or(c.stage.clone()).unwrap_or_default();
                    format!("Scope: {}   Commit: {}   Credits: {:.1}   {}\n{}",t.scope,t.sha.as_deref().unwrap_or("-"),c.aic.unwrap_or_default(),clean(&next),clean(preview))
                }).unwrap_or_default()
            }else{clean(&notice)};
            f.render_widget(Paragraph::new(detail).wrap(Wrap{trim:false}),a[2]);
            let keys=match &edit{Some((Prompt::Goal,s))=>format!("Master goal: {s}"),Some((Prompt::Cancel(id),s))=>format!("Cancel task {id}. Reason: {s}"),
                None=>"Up/Down select | a ask master | s start | Enter attach | c cancel | q leave board".into()};
            f.render_widget(Paragraph::new(keys).wrap(Wrap{trim:false}),a[3]);
        })?;
        if !event::poll(Duration::from_millis(300))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        if let Some((_, text)) = edit.as_mut() {
            match key.code {
                KeyCode::Esc => edit = None,
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) if text.len() < 8192 && !c.is_control() => text.push(c),
                KeyCode::Enter if !text.trim().is_empty() => {
                    let (p, s) = edit.take().context("input prompt")?;
                    let r = match p {
                        Prompt::Goal => Request::Ask { goal: s },
                        Prompt::Cancel(task) => Request::Cancel { task, reason: s },
                    };
                    notice = match call(ws, r) {
                        Ok(v) => v.to_string(),
                        Err(e) => format!("{e:#}"),
                    };
                }
                _ => {}
            }
            continue;
        }
        notice.clear();
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => break,
            KeyCode::Up => selected = board.tasks.get(pos.saturating_sub(1)).map(|c| c.task.id),
            KeyCode::Down => {
                if let Some(c) = board.tasks.get(pos + 1) {
                    selected = Some(c.task.id)
                }
            }
            KeyCode::Char('a') => edit = Some((Prompt::Goal, String::new())),
            KeyCode::Char('c') => {
                if let Some(id) = selected {
                    edit = Some((Prompt::Cancel(id), String::new()))
                }
            }
            KeyCode::Char('s') => {
                if let Some(task) = selected {
                    notice = match call(ws, Request::Start { task }) {
                        Ok(_) => format!("Started task {task}"),
                        Err(e) => format!("{e:#}"),
                    };
                }
            }
            KeyCode::Enter => {
                if let Some(id) = selected {
                    if let Err(e) = session(ws, id, &mut term) {
                        notice = format!("{e:#}");
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn incomplete_status_frame_reconnects_but_a_bad_reply_is_not_retried() {
        let mut tries = 0;
        let (_, recovered) = read_board(|| {
            tries += 1;
            if tries == 1 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            Ok(serde_json::json!({"tasks":[],"agents":{},"live":{}}))
        })
        .unwrap();
        assert!(recovered);
        assert_eq!(tries, 2);
        let mut tries = 0;
        assert!(read_board(|| {
            tries += 1;
            Ok(Value::Null)
        })
        .is_err());
        assert_eq!(tries, 1);
    }

    #[test]
    fn legacy_ctrl_bracket_detaches_without_consuming_a_plain_five() {
        let key = |c, modifiers| key_bytes(KeyEvent::new(KeyCode::Char(c), modifiers));
        assert_eq!(key('5', KeyModifiers::CONTROL), [0x1d]);
        assert_eq!(key(']', KeyModifiers::CONTROL), [0x1d]);
        assert_eq!(key('5', KeyModifiers::NONE), b"5");
    }
}
