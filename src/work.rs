//! The Copilot session of a ticket: its start, its next parts, and what Brigade remembers about it.
use crate::{
    git::{is_repository, Checkout},
    project::{Project, MAIN},
    tickets::{State, Ticket},
    tmux::{now, tmux, Session},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// What Brigade remembers about a ticket, in `.brigade/run/<number>/run.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    /// The Copilot conversation. One ticket has one conversation.
    pub conversation: String,
    pub folder: PathBuf,
    pub checkout: Option<Checkout>,
    /// The checkout is new, and the setup command did not run yet.
    pub fresh: bool,
    /// The text that starts the next part of the conversation.
    pub prompt: Option<String>,
    pub model: Option<String>,
    /// The credits of the conversation until now.
    pub credits: f64,
    /// The credits of earlier conversations. Only the session of the user has them.
    pub earlier: f64,
    /// At this number of credits, Brigade asks the user.
    pub limit: u32,
    /// The last start of its window.
    pub started: i64,
    /// Its end.
    pub ended: i64,
    /// Starts that ended after a short time, one after the other.
    pub crashes: u32,
    /// Notes to an agent that stopped and did not say why.
    pub reminders: u32,
    /// Errors of Copilot, one after the other, and the time of the last one.
    pub errors: u32,
    pub error_at: i64,
    /// Its commits are in the target branch.
    pub merged: bool,
    /// The publish command failed, and the agent corrects this now.
    pub unpublished: bool,
    pub question: Option<Question>,
    pub wait: Option<Wait>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub text: String,
    pub recommend: String,
    pub about: About,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum About {
    /// The agent asks.
    Work,
    /// The ticket used its credits.
    Limit,
    /// Brigade cannot continue alone.
    Trouble,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wait {
    pub reason: String,
    /// The wait ends when this command succeeds. Without it, it ends at `next`.
    pub until: Option<String>,
    pub every: Option<i64>,
    pub since: i64,
    pub next: i64,
    pub tries: u32,
    /// Copilot itself had an error, so new tickets would have it too.
    pub copilot: bool,
}

/// Copilot can review the end of a turn with a second model. This model reads only the text of the
/// user, so the text must say that a question or a wait is a good end.
const END: &str = "This turn is complete after one successful `brigade done`, `brigade ask` or `brigade wait`, also if the ticket is still open then. Brigade starts the next turn when the answer is there or the wait is over.";
const INTERRUPTED: &str = "Your session ended before the ticket was complete. Look at the state of your checkout, and continue.";

fn first_prompt(ticket: &Ticket, before: &[Ticket]) -> String {
    let mut text = format!(
        "Ticket {}: {}\n\n{}\n",
        ticket.number, ticket.title, ticket.text
    );
    for t in before {
        if let Some(result) = t.section("Result") {
            text.push_str(&format!(
                "\n---\nTicket {} ({}) came before this one. Its result:\n\n{result}\n",
                t.number, t.title
            ));
        }
    }
    text + "\n---\n" + END
}

impl Project {
    pub fn run(&self, name: &str) -> Run {
        let text = fs::read(self.run_dir(name).join("run.json")).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }
    /// The caller has the guard.
    pub fn save(&self, name: &str, run: &Run) -> Result<()> {
        let folder = self.run_dir(name);
        fs::create_dir_all(&folder)?;
        let new = folder.join("run.new");
        fs::write(&new, serde_json::to_vec_pretty(run)?)?;
        Ok(fs::rename(new, folder.join("run.json"))?)
    }
    /// What Copilot wrote at the end of a session: the total of its conversation. Returns false if
    /// there was nothing new. The caller has the guard.
    pub fn settle(&self, name: &str, run: &mut Run) -> bool {
        let file = self.run_dir(name).join("usage.json");
        let total = |text: Vec<u8>| {
            let usage: serde_json::Value = serde_json::from_slice(&text).ok()?;
            usage["totalNanoAiu"].as_f64().map(|n| n / 1e9)
        };
        let Some(total) = fs::read(&file).ok().and_then(total) else {
            return false;
        };
        run.credits = run.credits.max(total);
        fs::remove_file(file).is_ok()
    }
    /// Remember the credits that the screen of an open session shows.
    pub fn count(&self, name: &str, shown: Option<f64>) -> Result<()> {
        let Some(shown) = shown else { return Ok(()) };
        if shown > self.run(name).credits {
            let _guard = self.guard()?;
            let mut run = self.run(name);
            run.credits = run.credits.max(shown);
            self.save(name, &run)?;
        }
        Ok(())
    }
    /// The next session of the user starts a new conversation.
    pub fn forget_conversation(&self) -> Result<()> {
        let _guard = self.guard()?;
        let mut run = self.run(MAIN);
        self.settle(MAIN, &mut run);
        let earlier = run.earlier + run.credits;
        let new = Run {
            earlier,
            ..Run::default()
        };
        self.save(MAIN, &new)
    }
    /// The place of a new ticket: a checkout of its own, or the folder itself.
    fn prepare(&self, ticket: &Ticket) -> Result<Run> {
        let folder = self.folder(&ticket.folder);
        ensure!(folder.is_dir(), "there is no folder {}", folder.display());
        let settings = self.settings()?;
        let mut run = Run {
            conversation: uuid::Uuid::new_v4().to_string(),
            model: ticket.model.clone().or(settings.model),
            limit: settings.limit,
            folder: folder.clone(),
            ..Run::default()
        };
        if !ticket.direct && is_repository(&folder) {
            let name = format!("{}-{}", ticket.number, ticket.name);
            let checkout = Checkout::create(&folder, &self.dir.join("worktrees"), &name)?;
            // The folder of a ticket can be a part of its repository.
            let inside = crate::git::git(&folder, &["rev-parse", "--show-prefix"])?;
            run.folder = checkout.path.join(inside);
            run.checkout = Some(checkout);
            run.fresh = true;
        }
        Ok(run)
    }
    /// Open the window of a ticket: its first start, or the next part of its conversation.
    pub fn begin(&self, session: &Session, number: &str) -> Result<()> {
        let _guard = self.guard()?;
        let ticket = self.ticket(number)?;
        let mut run = self.run(number);
        self.settle(number, &mut run);
        if run.conversation.is_empty() {
            let all = self.tickets();
            let before = ticket.after.iter();
            let before = before.filter_map(|n| all.iter().find(|t| &t.number == n).cloned());
            let text = first_prompt(&ticket, &before.collect::<Vec<_>>());
            run = self.prepare(&ticket)?;
            run.prompt = Some(text);
            self.record(number, "started", "")?;
        } else {
            if let Some(checkout) = &run.checkout {
                checkout.open()?;
            }
            // A ticket that works already has lost its window.
            let lost = ticket.state == State::Working;
            run.crashes = match lost && now() - run.started < 120 {
                true => run.crashes + 1,
                false => 0,
            };
            let more = self.take_waiting(number)?;
            let mut parts: Vec<_> = run.prompt.take().into_iter().collect();
            parts.extend(Some(more).filter(|t| !t.is_empty()));
            if parts.is_empty() {
                let file = ticket.file.display();
                parts.push(format!("{INTERRUPTED} The ticket is in {file}."));
            }
            parts.push(END.into());
            run.prompt = Some(parts.join("\n\n"));
            self.record(number, "continued", "")?;
        }
        run.started = now();
        self.save(number, &run)?;
        self.set_state(&ticket, State::Working)?;
        session.add(self, &ticket, &run.folder)
    }
    /// Run the setup command in a new checkout. Its output is on the screen of the ticket.
    fn set_up(&self, number: &str, run: &mut Run) -> Result<()> {
        let ticket = self.ticket(number)?;
        let setup = self.settings()?.repository(&ticket.folder).setup;
        if let Some(command) = setup.filter(|_| run.fresh) {
            println!("$ {command}");
            let status = Command::new("sh")
                .args(["-c", &command])
                .current_dir(&run.folder)
                .env("CI", "true")
                .stdin(Stdio::null())
                .status()?;
            if !status.success() {
                let prompt = run.prompt.take().unwrap_or_default();
                run.prompt = Some(format!(
                    "{prompt}\n---\nThe setup command of this checkout failed: `{command}`. Find out why before you start.\n"
                ));
            }
        }
        run.fresh = false;
        Ok(())
    }
    /// Become the Copilot session of a ticket, or of the user. This runs in its tmux window.
    pub fn run_agent(&self, name: &str) -> Result<()> {
        use std::os::unix::process::CommandExt;
        let main = name == MAIN;
        if let Ok(pane) = std::env::var("TMUX_PANE") {
            // Keep an error on the screen, and do not let the program change the name.
            for option in [["remain-on-exit", "failed"], ["allow-rename", "off"]] {
                let args = [&["set-option", "-w", "-t", &pane][..], &option].concat();
                tmux(&args)?;
            }
        }
        let mut run = self.run(name);
        if !main {
            self.set_up(name, &mut run)?;
        }
        let guard = self.guard()?;
        self.settle(name, &mut run);
        if run.conversation.is_empty() {
            run.conversation = uuid::Uuid::new_v4().to_string();
            run.folder = self.root.clone();
        }
        let prompt = run.prompt.take();
        self.save(name, &run)?;
        drop(guard);
        let place = match &run.checkout {
            Some(c) => format!(
                "Your folder is a separate Git worktree of `{}` on the branch `{}`. Commit your work there. `brigade done` merges it into `{}`.",
                c.repo.display(),
                c.branch,
                c.target
            ),
            None => "You work directly in this folder, without a checkout of your own. Nothing is merged at the end.".into(),
        };
        let folder = self.run_dir(name);
        let instructions = self.instructions(name, &place)?;
        fs::write(folder.join("brigade.instructions.md"), instructions)?;
        let list = |name: &str, first: &Path, separator: &str| {
            let old = std::env::var(name).ok().filter(|v| !v.is_empty());
            let old = old.map(|v| format!("{separator}{v}"));
            format!("{}{}", first.display(), old.unwrap_or_default())
        };
        let program = std::env::current_exe()?;
        let program = program.parent().context("find the folder of Brigade")?;
        let extra = "COPILOT_CUSTOM_INSTRUCTIONS_DIRS";
        let mut copilot = Command::new("copilot");
        copilot
            .current_dir(&run.folder)
            .env("BRIGADE_ROOT", &self.root)
            .env("PATH", list("PATH", program, ":"))
            .env(extra, list(extra, &folder, ","))
            .args(["--allow-all", "--session-id", &run.conversation])
            .arg("--usage-output-file")
            .arg(folder.join("usage.json"));
        let settings = self.settings()?;
        if main {
            copilot
                .env("BRIGADE_SESSION", MAIN)
                .args(settings.main_args);
        } else {
            copilot
                .env("BRIGADE_TICKET", name)
                // A moving picture in the header would look like work.
                .env("COPILOT_MASCOT_BLINK", "0")
                // Brigade tells the user what is important.
                .env("COPILOT_DISABLE_DESKTOP_NOTIFICATIONS", "1")
                // The user does not see a form in another window, so an agent uses `brigade ask`.
                .arg("--no-ask-user")
                .args(["--max-ai-credits", &run.limit.to_string()])
                .args(settings.args);
            if let Some(model) = &run.model {
                copilot.args(["--model", model]);
            }
        }
        if let Some(text) = prompt {
            copilot.args(["--interactive", &text]);
        }
        Err(copilot.exec())
            .context("start the Copilot CLI; install it first, then run `copilot login`")
    }
}
