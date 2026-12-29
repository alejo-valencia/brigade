//! Each agent is a normal program in its own tmux window. tmux knows which agents are open.
use crate::team::{Team, MAIN};
use anyhow::{ensure, Context, Result};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Copilot shows this sign at the start of its input line.
const PROMPT: &str = "❯";

pub fn now() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.unwrap_or_default().as_secs() as i64
}
fn run(args: &[&str], input: &str) -> Result<String> {
    // Without -u, tmux replaces the prompt sign if the locale is not set.
    let mut child = Command::new("tmux")
        .arg("-u")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("start tmux; install it with `brew install tmux`")?;
    let mut stdin = child.stdin.take().context("write to tmux")?;
    // tmux can end before it reads its input.
    let _ = stdin.write_all(input.as_bytes());
    drop(stdin);
    let out = child.wait_with_output()?;
    let said = String::from_utf8_lossy(&out.stderr);
    ensure!(out.status.success(), "tmux {}: {}", args[0], said.trim());
    Ok(String::from_utf8_lossy(&out.stdout)
        .trim_end_matches('\n')
        .into())
}
pub fn tmux(args: &[&str]) -> Result<String> {
    run(args, "")
}

/// The terminal of one agent.
#[derive(Clone, Debug)]
pub struct Pane {
    pub id: String,
    pub agent: String,
    /// The number that opens its window: the tmux prefix, then this number.
    pub window: String,
    /// Seconds since its program last wrote to the screen.
    pub quiet: i64,
    /// Its program ended with an error. The screen shows why.
    pub failed: bool,
}
/// The tmux session of one team.
pub struct Session {
    pub name: String,
}
impl Session {
    pub fn find(team: &Team) -> Result<Option<Self>> {
        // tmux reports an error if it has no session at all.
        let list = tmux(&["list-sessions", "-F", "#{@brigade}\t#{session_name}"]);
        let root = team.root.to_string_lossy();
        Ok(list.unwrap_or_default().lines().find_map(|line| {
            let (owner, name) = line.split_once('\t')?;
            (owner == root).then(|| Self { name: name.into() })
        }))
    }
    pub fn panes(&self) -> Result<Vec<Pane>> {
        let format = "#{pane_id}\t#{@agent}\t#{window_index}\t#{window_activity}\t#{pane_dead}";
        let list = tmux(&["list-panes", "-s", "-t", &self.target(""), "-F", format])?;
        let panes = list.lines().filter_map(|line| {
            let f: Vec<_> = line.split('\t').collect();
            let [id, agent, window, active, dead] = f[..] else {
                return None;
            };
            Some(Pane {
                id: id.into(),
                agent: agent.into(),
                window: window.into(),
                quiet: now() - active.parse::<i64>().ok()?,
                failed: dead == "1",
            })
        });
        Ok(panes.filter(|p| !p.agent.is_empty()).collect())
    }
    pub fn pane(&self, agent: &str) -> Result<Option<Pane>> {
        let mut panes = self.panes()?.into_iter();
        Ok(panes.find(|p| p.agent == agent && !p.failed))
    }
    fn target(&self, window: &str) -> String {
        format!("={}:{window}", self.name)
    }
    /// Open the team: the main agent, and the list of agents beside it.
    pub fn open(team: &Team) -> Result<Self> {
        let session = match Self::find(team)? {
            Some(s) => s,
            None => Self::create(team)?,
        };
        let panes = session.panes()?;
        let find = |agent: &str| panes.iter().find(|p| p.agent == agent);
        match (find(MAIN), find(WATCH)) {
            (Some(main), _) if main.failed => {
                let args = ["respawn-pane", "-k", "-t", &main.id];
                launch(team, &args, MAIN, &team.root)?;
            }
            (Some(main), None) => {
                let args = ["split-window", "-d", "-h", "-l", "52", "-t", &main.id];
                launch(team, &args, WATCH, &team.root)?;
            }
            (None, Some(list)) => {
                let args = ["split-window", "-h", "-b", "-t", &list.id];
                launch(team, &args, MAIN, &team.root)?;
            }
            (None, None) => {
                let args = ["new-window", "-n", MAIN, "-t", &session.target("")];
                launch(team, &args, MAIN, &team.root)?;
                return Self::open(team);
            }
            _ => {}
        }
        Ok(session)
    }
    fn create(team: &Team) -> Result<Self> {
        let folder = team.root.file_name().unwrap_or_default().to_string_lossy();
        let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
        let base = format!("brigade-{}", folder.chars().map(plain).collect::<String>());
        let taken = tmux(&["list-sessions", "-F", "#{session_name}"]).unwrap_or_default();
        let free = |name: &String| !taken.lines().any(|t| t == name);
        let more = (2..).map(|n| format!("{base}-{n}"));
        let mut names = std::iter::once(base.clone()).chain(more);
        let name = names.find(free).context("name the session")?;
        let args = [
            "new-session",
            "-d",
            "-x",
            "190",
            "-y",
            "50",
            "-s",
            &name,
            "-n",
            MAIN,
        ];
        launch(team, &args, MAIN, &team.root)?;
        let session = Self { name };
        let root = team.root.to_string_lossy();
        let options = [
            ["@brigade", &root],
            // Without the mouse, the scroll wheel puts old prompts into the input line of Copilot.
            ["mouse", "on"],
            // The usual limit of 10 characters cuts the name of the session.
            ["status-left-length", "40"],
        ];
        for [option, value] in options {
            tmux(&["set-option", "-t", &session.target(""), option, value])?;
        }
        Ok(session)
    }
    /// Open a window for an agent. The user stays in the window that is open now.
    pub fn add(&self, team: &Team, agent: &str, folder: &Path) -> Result<()> {
        let args = ["new-window", "-d", "-n", agent, "-t", &self.target("")];
        launch(team, &args, agent, folder)
    }
    /// Show the team in this terminal.
    pub fn attach(&self) -> Result<()> {
        use std::os::unix::process::CommandExt;
        let inside = std::env::var_os("TMUX").is_some();
        let action = if inside {
            "switch-client"
        } else {
            "attach-session"
        };
        let mut command = Command::new("tmux");
        let error = command.args(["-u", action, "-t", &self.target("")]).exec();
        Err(error).context("open tmux")
    }
    /// Seconds since a person last pressed a key.
    fn away(&self) -> Result<i64> {
        let list = tmux(&[
            "list-clients",
            "-t",
            &self.target(""),
            "-F",
            "#{client_activity}",
        ])?;
        let last = list.lines().filter_map(|t| t.parse::<i64>().ok()).max();
        Ok(last.map_or(i64::MAX, |t| now() - t))
    }
    /// Type a message into a terminal. Returns false if it must wait, because a person types there
    /// or a question is open.
    pub fn deliver(&self, terminal: &Pane, text: &str) -> Result<bool> {
        let pane = terminal.id.as_str();
        let mut line = input_line(pane)?;
        let draft = line.starts_with(&format!("{PROMPT} "));
        if draft && self.away()? > 30 {
            // Copilot sets a forgotten draft aside with ctrl+s and gives it back later.
            tmux(&["send-keys", "-t", pane, "C-s"])?;
            sleep(Duration::from_millis(300));
            line = input_line(pane)?;
        }
        if line != PROMPT {
            return Ok(false);
        }
        let buffer = format!("brigade-{}", std::process::id());
        // Copilot shows a list for a word such as @file, and Enter selects an item from it. A space
        // closes the list.
        run(&["load-buffer", "-b", &buffer, "-"], &format!("{text} "))?;
        tmux(&["paste-buffer", "-p", "-d", "-b", &buffer, "-t", pane])?;
        // An immediate Enter would be a part of the pasted text.
        sleep(Duration::from_millis(400));
        for _ in 0..3 {
            tmux(&["send-keys", "-t", pane, "Enter"])?;
            sleep(Duration::from_millis(400));
            let screen = screen(terminal)?;
            let typed = input_area(&screen).map(|i| screen[i][PROMPT.len()..].trim());
            if !typed.is_some_and(|t| !t.is_empty() && text.starts_with(t)) {
                break;
            }
        }
        if draft && input_line(pane)? == PROMPT {
            tmux(&["send-keys", "-t", pane, "C-s"])?;
        }
        Ok(true)
    }
}
/// The agent name of the pane with the list.
pub const WATCH: &str = ":list";

/// Start `brigade` for one agent with a tmux command that creates a pane.
fn launch(team: &Team, create: &[&str], agent: &str, folder: &Path) -> Result<()> {
    let program = std::env::current_exe()?;
    let program = program.to_string_lossy();
    let path = std::env::var("PATH").unwrap_or_default();
    let (path, root) = (
        format!("PATH={path}"),
        format!("BRIGADE_ROOT={}", team.root.display()),
    );
    let folder = folder.to_string_lossy();
    let mut args = create.to_vec();
    args.extend(["-c", &folder, "-e", &path, "-e", &root]);
    if create[0] != "respawn-pane" {
        args.extend(["-P", "-F", "#{pane_id}"]);
    }
    args.push(&program);
    match agent {
        WATCH => args.push("watch"),
        name => args.extend(["run-agent", name]),
    }
    let id = tmux(&args)?;
    if !id.is_empty() {
        tmux(&["set-option", "-p", "-t", &id, "@agent", agent])?;
    }
    Ok(())
}
/// The line with the cursor. Nobody types there if it has only the prompt sign.
fn input_line(pane: &str) -> Result<String> {
    let state = tmux(&[
        "display-message",
        "-p",
        "-t",
        pane,
        "#{pane_in_mode} #{cursor_y}",
    ])?;
    let Some(("0", y)) = state.split_once(' ') else {
        // A person scrolls back in this terminal.
        return Ok(String::new());
    };
    let line = tmux(&["capture-pane", "-p", "-t", pane, "-S", y, "-E", y])?;
    Ok(line.trim_end().into())
}
/// The first line of the input area: a prompt sign below a line across the screen.
fn input_area(screen: &[String]) -> Option<usize> {
    let rule = |l: &String| l.chars().all(|c| c == '─');
    let input = |i: &usize| screen[*i].starts_with(PROMPT) && rule(&screen[i - 1]);
    (1..screen.len()).rev().find(input)
}
/// The part of a screen that is worth reading, without frames and the input area.
pub fn readable(screen: &[String]) -> String {
    let frame = |c: char| c == ' ' || ('\u{2500}'..='\u{257f}').contains(&c);
    let end = input_area(screen).map_or(screen.len(), |i| i - 1);
    let lines = screen[..end].iter().map(|l| l.trim_matches(frame));
    lines
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
/// The text on the screen of a terminal, without empty lines.
pub fn screen(pane: &Pane) -> Result<Vec<String>> {
    // The note of tmux about an ended program moves the first line of an error out of view.
    let from = if pane.failed { "-9" } else { "0" };
    let text = tmux(&["capture-pane", "-p", "-t", &pane.id, "-S", from])?;
    let lines = text.lines().map(|l| l.trim_end().to_owned());
    Ok(lines.filter(|l| !l.is_empty()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_readable_screen_has_no_frames_and_no_input_area() {
        let lines = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
        let normal = lines("╭────╮\n│ Tip │\n╰────╯\n ❯ Message from main:\n   Build it\n ● Ran 2 commands\n Done.\n─────\n❯ draft\n─────\n Session: 3 AIC used");
        assert_eq!(
            readable(&normal),
            "Tip\n❯ Message from main:\nBuild it\n● Ran 2 commands\nDone."
        );
        // A question has no input line. All of its text is important.
        let question = lines("╭────╮\n│ Do you agree? │\n│ ❯ 1. Yes │\n╰────╯");
        assert_eq!(readable(&question), "Do you agree?\n❯ 1. Yes");
    }
}
