//! Each session is a normal program in its own tmux window. tmux knows which ones are open.
use crate::{
    project::{Project, MAIN},
    tickets::Ticket,
};
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// The sign at the start of Copilot's input line, and the start of the line above it. Copilot draws
/// the second style when it knows the colors of the terminal.
const PROMPTS: [(&str, &str); 2] = [("❯", "─"), ("┃", "╻")];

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
        .context("start tmux; install it first")?;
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

/// The terminal of one ticket, of the user's session, or of the list.
#[derive(Clone, Debug, Default)]
pub struct Pane {
    pub id: String,
    /// The number of its ticket, `main` or `:list`.
    pub name: String,
    /// The number that opens its window: the tmux prefix, then this number.
    pub window: String,
    pub pid: String,
    /// Seconds since its program last wrote to the screen.
    pub quiet: i64,
    /// Its program ended with an error. The screen shows why.
    pub failed: bool,
    /// The installation of Brigade that opened it.
    pub build: String,
}
/// A terminal that shows the workspace.
pub struct Client {
    pub name: String,
    pub width: usize,
    pub height: usize,
    active: i64,
}
/// The tmux session of one workspace.
pub struct Session {
    pub name: String,
}
impl Session {
    pub fn find(project: &Project) -> Result<Option<Self>> {
        // tmux reports an error if it has no session at all.
        let list = tmux(&["list-sessions", "-F", "#{@brigade}\t#{session_name}"]);
        let root = project.root.to_string_lossy();
        Ok(list.unwrap_or_default().lines().find_map(|line| {
            let (owner, name) = line.split_once('\t')?;
            (owner == root).then(|| Self { name: name.into() })
        }))
    }
    pub fn panes(&self) -> Result<Vec<Pane>> {
        let format =
            "#{pane_id}\t#{@agent}\t#{window_index}\t#{pane_pid}\t#{window_activity}\t#{pane_dead}\t#{@build}";
        let list = tmux(&["list-panes", "-s", "-t", &self.target(""), "-F", format])?;
        let panes = list.lines().filter_map(|line| {
            let f: Vec<_> = line.split('\t').collect();
            let [id, name, window, pid, active, dead, build] = f[..] else {
                return None;
            };
            Some(Pane {
                id: id.into(),
                name: name.into(),
                window: window.into(),
                pid: pid.into(),
                quiet: now() - active.parse::<i64>().ok()?,
                failed: dead == "1",
                build: build.into(),
            })
        });
        Ok(panes.filter(|p| !p.name.is_empty()).collect())
    }
    pub fn pane(&self, name: &str) -> Result<Option<Pane>> {
        let mut panes = self.panes()?.into_iter();
        Ok(panes.find(|p| p.name == name && !p.failed))
    }
    pub fn target(&self, window: &str) -> String {
        format!("={}:{window}", self.name)
    }
    /// Open the workspace: the list, and the user's session beside it. The list does the work of the
    /// queue, so it is enough on a server.
    pub fn open(project: &Project, with_main: bool) -> Result<Self> {
        let session = match Self::find(project)? {
            Some(s) => s,
            None => Self::create(project)?,
        };
        let panes = session.panes()?;
        let find = |name: &str| panes.iter().find(|p| p.name == name);
        let root = &project.root;
        match (find(MAIN), find(LIST)) {
            (Some(main), None) => {
                let args = ["split-window", "-d", "-h", "-l", "52", "-t", &main.id];
                launch(project, &args, LIST, root)?;
            }
            (None, None) => {
                let args = ["new-window", "-d", "-n", MAIN, "-t", &session.target("0")];
                launch(project, &args, LIST, root)?;
                return Self::open(project, with_main);
            }
            (_, Some(list)) if list.build != build() => {
                // The list of an older Brigade. A new one does not interrupt the agents.
                let args = ["respawn-pane", "-k", "-t", &list.id];
                launch(project, &args, LIST, root)?;
            }
            _ => {}
        }
        match (find(MAIN), find(LIST)) {
            (Some(main), _) if main.failed && with_main => {
                let args = ["respawn-pane", "-k", "-t", &main.id];
                launch(project, &args, MAIN, root)?;
            }
            (None, Some(list)) if with_main && list.window == "0" => {
                let args = ["split-window", "-h", "-b", "-t", &list.id];
                launch(project, &args, MAIN, root)?;
            }
            (None, Some(_)) if with_main => {
                // On a narrow terminal, the list has a window of its own.
                let args = ["new-window", "-d", "-n", MAIN, "-t", &session.target("0")];
                launch(project, &args, MAIN, root)?;
            }
            _ => {}
        }
        session.dress(project)?;
        Ok(session)
    }
    fn create(project: &Project) -> Result<Self> {
        let folder = project.root.file_name().unwrap_or_default();
        let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
        let folder: String = folder.to_string_lossy().chars().map(plain).collect();
        let base = format!("brigade-{folder}");
        let taken = tmux(&["list-sessions", "-F", "#{session_name}"]).unwrap_or_default();
        let free = |name: &String| !taken.lines().any(|t| t == name);
        let more = (2..).map(|n| format!("{base}-{n}"));
        let mut names = std::iter::once(base.clone()).chain(more);
        let name = names.find(free).context("name the session")?;
        let size = ["-x", "190", "-y", "50"];
        let args = [
            &["new-session", "-d"][..],
            &size,
            &["-s", &name, "-n", MAIN],
        ]
        .concat();
        launch(project, &args, LIST, &project.root)?;
        let session = Self { name };
        let root = project.root.to_string_lossy();
        let options = [
            ["@brigade", &root],
            // Without the mouse, the scroll wheel puts old prompts into the input line of Copilot.
            ["mouse", "on"],
            // The number of a window is the number of its ticket.
            ["renumber-windows", "off"],
        ];
        for [option, value] in options {
            tmux(&["set-option", "-t", &session.target(""), option, value])?;
        }
        let first = tmux(&[
            "display-message",
            "-p",
            "-t",
            &session.target(""),
            "#{window_index}",
        ])?;
        if first != "0" {
            tmux(&[
                "move-window",
                "-s",
                &session.target(&first),
                "-t",
                &session.target("0"),
            ])?;
        }
        Ok(session)
    }
    /// Draw the strip at the top: the brand, the folder, and a tab for each window.
    fn dress(&self, project: &Project) -> Result<()> {
        let folder = project
            .root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        // These characters have a meaning in a tmux format.
        let folder = folder.replace(['#', ',', '{', '}'], " ");
        let strip = STRIP
            .replace("{folder}", &folder)
            .replace("{prefix}", &prefix()?);
        let session = self.target("");
        let main = self.pane(MAIN)?.map(|p| p.id);
        let mut args = Vec::new();
        for (option, value) in [
            ("status", "on"),
            ("status-position", "top"),
            ("status-style", "fg=#f3f4f6,bg=#1f2937"),
            ("status-format[0]", &strip),
            ("message-style", "fg=#111827,bg=#ea580c"),
        ] {
            args.extend(["set-option", "-t", &session, option, value, ";"]);
        }
        for option in ["pane-border-style", "pane-active-border-style"] {
            if let Some(main) = &main {
                args.extend(["set-option", "-w", "-t", main, option, "fg=#4b5563", ";"]);
            }
        }
        args.pop();
        tmux(&args)?;
        Ok(())
    }
    /// Open a window for a ticket. The user stays in the window that is open now.
    pub fn add(&self, project: &Project, ticket: &Ticket, folder: &Path) -> Result<()> {
        // A tab has space for a short name only.
        let mut name: String = ticket.name.chars().take(18).collect();
        if name.len() < ticket.name.len() {
            name.truncate(name.rfind('-').unwrap_or(name.len()));
        }
        let index = ticket.number.parse::<u32>().unwrap_or(0).to_string();
        let open = |target: &str| {
            let args = ["new-window", "-d", "-n", &name, "-t", target];
            launch(project, &args, &ticket.number, folder)
        };
        // A window of the user can have this number already.
        open(&self.target(&index)).or_else(|_| open(&self.target("")))
    }
    /// Show the workspace in this terminal.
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
    /// The terminal of the person who pressed a key last.
    pub fn client(&self) -> Result<Option<Client>> {
        let format = "#{client_activity}\t#{client_name}\t#{client_width}\t#{client_height}";
        let list = tmux(&["list-clients", "-t", &self.target(""), "-F", format])?;
        let clients = list.lines().filter_map(|line| {
            let f: Vec<_> = line.split('\t').collect();
            Some(Client {
                active: f.first()?.parse().ok()?,
                name: (*f.get(1)?).into(),
                width: f.get(2)?.parse().ok()?,
                height: f.get(3)?.parse().ok()?,
            })
        });
        Ok(clients.max_by_key(|c| c.active))
    }
    /// Seconds since a person last pressed a key.
    fn away(&self) -> Result<i64> {
        Ok(self.client()?.map_or(i64::MAX, |c| now() - c.active))
    }
    /// Show a notification on the computer of each person who looks at the workspace. Many
    /// terminals do this for the sequence OSC 9, also through SSH.
    pub fn notify(&self, text: &str) -> Result<()> {
        let person = self.client()?;
        let list = self.panes()?.into_iter().find(|p| p.name == LIST);
        let Some(list) = list.filter(|_| person.is_some()) else {
            return Ok(());
        };
        // tmux sends a text between these marks to the terminal of the person. The list can be in a
        // window that this person does not see now.
        tmux(&[
            "set-option",
            "-p",
            "-t",
            &list.id,
            "allow-passthrough",
            "all",
        ])?;
        let terminal = tmux(&["display-message", "-p", "-t", &list.id, "#{pane_tty}"])?;
        let line = |c: char| if c.is_control() { ' ' } else { c };
        let text: String = text.chars().map(line).collect();
        fs::write(terminal, format!("\x1bPtmux;\x1b\x1b]9;{text}\x07\x1b\\"))?;
        Ok(())
    }
    /// Type a message into a terminal. Returns false if it must wait, because a person types there
    /// or answers a question.
    pub fn deliver(&self, terminal: &Pane, text: &str) -> Result<bool> {
        let pane = terminal.id.as_str();
        let before = input(pane)?;
        if before == Input::Draft && self.away()? > 30 {
            // Copilot sets a forgotten draft aside with ctrl+s and gives it back later.
            tmux(&["send-keys", "-t", pane, "C-s"])?;
            sleep(Duration::from_millis(300));
        }
        if input(pane)? != Input::Empty {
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
            let typed = input_area(&screen).map(|(_, typed)| typed);
            if !typed.is_some_and(|t| !t.is_empty() && text.starts_with(t)) {
                break;
            }
        }
        if before == Input::Draft && input(pane)? == Input::Empty {
            tmux(&["send-keys", "-t", pane, "C-s"])?;
        }
        Ok(true)
    }
}
/// The name of the pane with the list.
pub const LIST: &str = ":list";
/// The number of its own window, if the terminal is narrow. No ticket has this number.
pub const LIST_WINDOW: &str = "9999";

/// Close the terminal of a session, and wait for its end. Two programs must not write the same
/// conversation.
pub fn close(pane: &Pane) -> Result<()> {
    tmux(&["kill-pane", "-t", &pane.id])?;
    let Ok(pid) = pane.pid.parse::<libc::pid_t>() else {
        return Ok(());
    };
    for _ in 0..60 {
        // SAFETY: signal 0 only asks if the process exists.
        if unsafe { libc::kill(pid, 0) } != 0 {
            break;
        }
        sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// The strip in the language of tmux. A narrow terminal gets only the sign of the brand. The point
/// of a tab comes from the option `@state` of its window. Colors must be in lower case here.
const STRIP: &str = concat!(
    "#[align=left]#[bg=#ea580c fg=#111827 bold] ⬢ #{?#{e|<:#{client_width},80},,Brigade }",
    "#[default]#{?#{e|<:#{client_width},80},,#[bold]  {folder}  }#[default] ",
    "#[list=on]#[list=left-marker]< #[list=right-marker] >#[list=on]",
    "#{W:#[range=window|#{window_index} fg=#9ca3af] #{?#{==:#{window_index},9999},,#{window_index} }",
    "#[fg=#f3f4f6]#{window_name}#{?#{==:#{@state},working},#[fg=#3fb950] ●,",
    "#{?#{==:#{@state},asks},#[fg=#e2aa29] ●,}}",
    " #[norange default],",
    "#[range=window|#{window_index} list=focus bg=#f3f4f6 fg=#111827 bold] ",
    "#{?#{==:#{window_index},9999},,#{window_index} }",
    "#{window_name}#{?#{==:#{@state},working},#[fg=#1a7f37] ●,",
    "#{?#{==:#{@state},asks},#[fg=#9a6700] ●,}}",
    " #[norange list=on default]}#[nolist align=right]",
    "#{?@asks,#[bg=#e2aa29 fg=#111827] #{@asks} #{?#{==:#{@asks},1},question,questions}",
    "#{?#{e|<:#{client_width},80},, for you} #[default],}",
    "#{?#{e|<:#{client_width},100},,#[bold]  {prefix} d#[nobold fg=#9ca3af] leave  }",
);

/// The keys before a tmux command, for example `ctrl+b`.
pub fn prefix() -> Result<String> {
    Ok(tmux(&["show-options", "-gv", "prefix"])?.replace("C-", "ctrl+"))
}
/// A value that changes with each installation of Brigade.
fn build() -> String {
    let time = std::env::current_exe().and_then(|p| p.metadata()?.modified());
    let time = time.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    time.unwrap_or_default().as_nanos().to_string()
}

/// Start `brigade` for a ticket, the user's session or the list, with a tmux command that creates a
/// pane.
fn launch(project: &Project, create: &[&str], name: &str, folder: &Path) -> Result<()> {
    let program = std::env::current_exe()?;
    let program = program.to_string_lossy();
    let path = std::env::var("PATH").unwrap_or_default();
    let (path, root) = (
        format!("PATH={path}"),
        format!("BRIGADE_ROOT={}", project.root.display()),
    );
    let folder = folder.to_string_lossy();
    let mut args = create.to_vec();
    args.extend(["-c", &folder, "-e", &path, "-e", &root]);
    if create[0] != "respawn-pane" {
        args.extend(["-P", "-F", "#{pane_id}"]);
    }
    args.push(&program);
    match name {
        LIST => args.push("watch"),
        name => args.extend(["run-agent", name]),
    }
    let new = tmux(&args)?;
    // The pane of `respawn-pane` is known already.
    let id = create.last().filter(|_| new.is_empty()).copied();
    let id = id.unwrap_or(&new);
    let set = ["set-option", "-p", "-t", id];
    let marks = [&["@agent", name, ";"][..], &set, &["@build", &build()]];
    tmux(&[&set[..], &marks.concat()].concat())?;
    Ok(())
}
#[derive(Debug, PartialEq, Eq)]
enum Input {
    Empty,
    /// Somebody typed a text and did not send it.
    Draft,
    /// The cursor is in another place, for example in a question.
    Closed,
}
fn input(pane: &str) -> Result<Input> {
    let format = "#{pane_in_mode} #{cursor_y}";
    let state = tmux(&["display-message", "-p", "-t", pane, format])?;
    let Some(("0", y)) = state.split_once(' ') else {
        // A person scrolls back in this terminal.
        return Ok(Input::Closed);
    };
    let screen = tmux(&["capture-pane", "-p", "-t", pane])?;
    Ok(input_at(&screen, y.parse()?))
}
fn input_at(screen: &str, y: usize) -> Input {
    let mut lines = screen.lines().skip(y.saturating_sub(1)).map(str::trim_end);
    let above = if y == 0 {
        ""
    } else {
        lines.next().unwrap_or_default()
    };
    let line = lines.next().unwrap_or_default();
    let below = lines.next().unwrap_or_default();
    // A draft can have several lines, and the cursor can be in an empty one.
    let alone = match line.chars().next() {
        Some('❯') => below.is_empty() || below.starts_with('─'),
        Some('┃') => above.starts_with('╻') && below.starts_with('╹'),
        _ => return Input::Closed,
    };
    if alone && line.chars().count() == 1 {
        Input::Empty
    } else {
        Input::Draft
    }
}
/// The first line of the input area, and the text in it.
fn input_area(screen: &[String]) -> Option<(usize, &str)> {
    let find = |i: usize| {
        let mut styles = PROMPTS.iter();
        styles.find_map(|(sign, above)| {
            let typed = screen[i].strip_prefix(sign)?;
            let first = screen[i - 1].starts_with(above);
            first.then_some((i, typed.trim()))
        })
    };
    (1..screen.len()).rev().find_map(find)
}
/// Copilot shows its input line, so no dialog is open.
pub fn has_input(screen: &[String]) -> bool {
    input_area(screen).is_some()
}
/// The part of a screen that is worth reading, without frames and the input area.
pub fn readable(screen: &[String]) -> String {
    let frame = |c: char| c == ' ' || ('\u{2500}'..='\u{259f}').contains(&c);
    let end = input_area(screen).map_or(screen.len(), |(i, _)| i - 1);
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
        // With a real terminal, Copilot draws colored boxes.
        let boxes = lines("▄▄▄▄\n Build it\n▀▀▀▀\n Done.\n╻▄▄▄▄\n┃ one\n┃ two\n╹▀▀▀▀\n Allow All");
        assert_eq!(readable(&boxes), "Build it\nDone.");
        assert_eq!(input_area(&boxes), Some((5, "one")));
    }

    #[test]
    fn a_message_never_goes_into_a_draft() {
        let plain = |a: &str, b: &str| format!(" Done.\n─────\n❯{a}\n{b}─────\n Allow All");
        assert_eq!(input_at(&plain("", ""), 2), Input::Empty);
        assert_eq!(input_at(&plain(" half", ""), 2), Input::Draft);
        assert_eq!(input_at(&plain("", "  second line\n"), 2), Input::Draft);
        let colored = |rest: &str| format!(" Done.\n╻▄▄▄▄\n┃{rest}\n╹▀▀▀▀\n Allow All");
        assert_eq!(input_at(&colored(""), 2), Input::Empty);
        assert_eq!(input_at(&colored(" half"), 2), Input::Draft);
        // The cursor is in the empty second line of a draft.
        assert_eq!(input_at(&colored(" first line\n┃"), 3), Input::Draft);
        assert_eq!(input_at("╭───╮\n│ ❯ 1. Yes │\n╰───╯", 1), Input::Closed);
        assert_eq!(input_at("❯", 0), Input::Empty);
    }
}
