//! Start, show and stop agents.
use crate::{
    mail::{owed, sender, Entry, Kind},
    team::{Agent, Team, MAIN},
    tmux::{self, now, tmux, Pane, Session},
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::Duration,
};

/// What Brigade remembers about the last session of an agent.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    /// The Copilot conversation.
    pub conversation: String,
    pub work: String,
    /// The text that starts the next session.
    prompt: Option<String>,
    pub folder: PathBuf,
    pub model: Option<String>,
    pub checkout: Option<Checkout>,
    /// The credits of this conversation that a stop reported already.
    credits: f64,
}
/// A Git worktree of an agent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Checkout {
    repo: PathBuf,
    path: PathBuf,
    pub branch: String,
    base: String,
}
pub struct Start<'a> {
    pub agent: &'a str,
    pub work: &'a str,
    pub model: Option<String>,
    /// Where the checkout starts.
    pub at: Option<&'a str>,
    /// Open the last conversation and checkout again.
    pub again: bool,
}

fn git(folder: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .output()
        .context("start git")?;
    let said = String::from_utf8_lossy(&out.stderr);
    ensure!(out.status.success(), "git {}: {}", args[0], said.trim());
    Ok(String::from_utf8_lossy(&out.stdout).trim().into())
}
impl Checkout {
    fn create(team: &Team, repo: &Path, agent: &str, at: Option<&str>) -> Result<Self> {
        let repo: PathBuf = git(repo, &["rev-parse", "--show-toplevel"])?.into();
        let base = git(&repo, &["rev-parse", "--verify", at.unwrap_or("HEAD")])
            .context("the repository needs this commit before an agent can start")?;
        let started = team.entries().into_iter();
        let started = started.filter(|e| e.kind == Kind::Work && e.to == agent);
        // Do not use a number again, also if its branch is merged and gone.
        let mut number = started.count() + 1;
        loop {
            // The dot makes the second work of `dev` different from its copy `dev-2`.
            let name = format!("{agent}.{number}");
            let (branch, path) = (
                format!("brigade/{name}"),
                team.dir.join("worktrees").join(&name),
            );
            let known = git(&repo, &["rev-parse", "--verify", "--quiet", &branch]).is_ok();
            if !known && !path.exists() {
                let checkout = Self {
                    repo,
                    path,
                    branch,
                    base,
                };
                checkout.open()?;
                return Ok(checkout);
            }
            number += 1;
        }
    }
    /// Create the folder, unless it is still there.
    fn open(&self) -> Result<()> {
        if self.path.is_dir() {
            return Ok(());
        }
        let path = self.path.to_string_lossy();
        // A deleted folder stays registered until this command.
        git(&self.repo, &["worktree", "prune"])?;
        let known = git(
            &self.repo,
            &["rev-parse", "--verify", "--quiet", &self.branch],
        )
        .is_ok();
        let args: &[&str] = if known {
            &["worktree", "add", "--quiet", &path, &self.branch]
        } else {
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                &self.branch,
                &path,
                &self.base,
            ]
        };
        git(&self.repo, args)?;
        Ok(())
    }
    /// Remove what nobody needs any more. Git refuses to remove work that would be lost.
    fn close(&self) -> Result<String> {
        if self.path.is_dir() {
            let path = self.path.to_string_lossy();
            if git(&self.repo, &["worktree", "remove", &path]).is_err() {
                return Ok(format!(
                    "Its folder {path} stays: it has files without a commit."
                ));
            }
        }
        let Ok(tip) = git(
            &self.repo,
            &["rev-parse", "--verify", "--quiet", &self.branch],
        ) else {
            return Ok(String::new());
        };
        let unused = tip == self.base;
        let delete = if unused { "-D" } else { "-d" };
        if git(&self.repo, &["branch", delete, &self.branch]).is_err() {
            return Ok(format!(
                "Its branch {} stays: it is not merged.",
                self.branch
            ));
        }
        Ok(String::new())
    }
}

impl Team {
    pub fn last_run(&self, agent: &str) -> Option<Run> {
        let text = fs::read(self.run_dir(agent).join("run.json")).ok()?;
        serde_json::from_slice(&text).ok()
    }
    fn save_run(&self, agent: &str, run: &Run) -> Result<()> {
        let folder = self.run_dir(agent);
        fs::create_dir_all(&folder)?;
        Ok(fs::write(
            folder.join("run.json"),
            serde_json::to_vec_pretty(run)?,
        )?)
    }
    /// The next session of the main agent starts a new conversation.
    pub fn forget_conversation(&self) -> Result<()> {
        self.save_run(MAIN, &Run::default())
    }
    pub fn start(&self, order: Start<'_>) -> Result<String> {
        let agent = self.agent(order.agent)?;
        let name = agent.name.as_str();
        ensure!(name != MAIN, "`brigade` opens the main agent");
        ensure!(!order.work.trim().is_empty(), "the work is empty");
        let session = Session::open(self)?;
        for pane in session.panes()?.iter().filter(|p| p.agent == name) {
            ensure!(
                pane.failed,
                "{name} is open already; send it a message, stop it, or start a copy such as {name}-2"
            );
            tmux(&["kill-pane", "-t", &pane.id])?;
        }
        let folder = self.root.join(&agent.folder);
        ensure!(folder.is_dir(), "{} does not exist", folder.display());
        let from = sender();
        let text = format!("Message from {from}:\n{}", order.work.trim());
        let mut run = match self.last_run(name) {
            Some(last) if order.again => {
                if let Some(c) = &last.checkout {
                    c.open()?;
                }
                last
            }
            None if order.again => bail!("{name} has no earlier conversation"),
            earlier => {
                if let Some(old) = earlier.and_then(|r| r.checkout) {
                    old.close()?;
                }
                let checkout = if agent.worktree {
                    Some(Checkout::create(self, &folder, name, order.at)?)
                } else {
                    ensure!(order.at.is_none(), "{name} has no checkout of its own");
                    None
                };
                // The folder of an agent can be a part of its repository.
                let inside = |c: &Checkout| -> Result<PathBuf> {
                    Ok(c.path.join(git(&folder, &["rev-parse", "--show-prefix"])?))
                };
                let own = checkout.as_ref().map(inside).transpose()?;
                Run {
                    conversation: uuid::Uuid::new_v4().to_string(),
                    folder: own.unwrap_or(folder),
                    checkout,
                    ..Run::default()
                }
            }
        };
        run.work = order.work.trim().into();
        run.prompt = Some(text);
        run.model = order.model.or(run.model).or(agent.model);
        self.save_run(name, &run)?;
        for old in self.waiting(name)? {
            fs::remove_file(old)?;
        }
        self.record(Kind::Work, &from, name, &run.work)?;
        session.add(self, name, &run.folder)?;
        // A program that cannot start ends in the first moment.
        sleep(Duration::from_millis(1200));
        let panes = session.panes()?;
        let pane = panes.iter().find(|p| p.agent == name);
        if let Some(failed) = pane.filter(|p| p.failed) {
            bail!(
                "{name} did not start:\n{}",
                tmux::screen(failed)?.join("\n")
            );
        }
        pane.with_context(|| format!("{name} ended immediately"))?;
        let place = match &run.checkout {
            Some(c) => format!("branch {} in {}", c.branch, c.path.display()),
            None => format!("folder {}", run.folder.display()),
        };
        Ok(format!(
            "Started {name}: {place}. It sends you a message when it finishes."
        ))
    }
    pub fn stop(&self, name: &str) -> Result<String> {
        let session = Session::find(self)?;
        let panes = session.map_or(Ok(Vec::new()), |s| s.panes())?;
        let open: Vec<_> = panes.iter().filter(|p| p.agent == name).collect();
        let run = self.last_run(name);
        if open.is_empty() && run.is_none() {
            self.agent(name)?;
        }
        for pane in &open {
            tmux(&["kill-pane", "-t", &pane.id])?;
        }
        for old in self.waiting(name)? {
            fs::remove_file(old)?;
        }
        let mut said = vec![if open.is_empty() {
            format!("{name} was not open.")
        } else {
            let used = self.used(name)?;
            let used = used.map_or(String::new(), |c| format!("It used {c:.1} AI credits."));
            self.record(Kind::Stop, &sender(), name, &used)?;
            format!("Stopped {name}. {used}").trim_end().into()
        }];
        if let Some(checkout) = run.and_then(|r| r.checkout) {
            said.push(checkout.close()?);
        }
        said.retain(|s| !s.is_empty());
        Ok(said.join(" "))
    }
    pub fn stop_all(&self) -> Result<String> {
        let mut said = Vec::new();
        for agent in self.agents()?.iter().filter(|a| a.name != MAIN) {
            let open = Session::find(self)?.map_or(Ok(None), |s| s.pane(&agent.name))?;
            if open.is_some() {
                said.push(self.stop(&agent.name)?);
            } else if let Some(c) = self.last_run(&agent.name).and_then(|r| r.checkout) {
                // Its branch can be merged since it stopped.
                let rest = c.close()?;
                if !rest.is_empty() {
                    said.push(format!("{}: {rest}", agent.name));
                }
            }
        }
        if let Some(session) = Session::find(self)? {
            tmux(&["kill-session", "-t", &format!("={}", session.name)])?;
            said.push("Closed the team.".into());
        }
        if said.is_empty() {
            said.push("The team is not open.".into());
        }
        Ok(said.join("\n"))
    }
    /// The credits since the last start. Copilot writes the total of the conversation when it ends.
    fn used(&self, name: &str) -> Result<Option<f64>> {
        let file = self.run_dir(name).join("usage.json");
        for _ in 0..30 {
            let text = fs::read(&file).unwrap_or_default();
            let usage: serde_json::Value = serde_json::from_slice(&text).unwrap_or_default();
            let total = usage["totalNanoAiu"].as_f64().map(|n| n / 1e9);
            if let (Some(total), Some(mut run)) = (total, self.last_run(name)) {
                let used = total - run.credits;
                run.credits = total;
                self.save_run(name, &run)?;
                return Ok(Some(used).filter(|c| *c > 0.0));
            }
            sleep(Duration::from_millis(100));
        }
        Ok(None)
    }
    /// Become the Copilot session of an agent. This runs in its tmux window.
    pub fn run_agent(&self, name: &str) -> Result<()> {
        use std::os::unix::process::CommandExt;
        let agent = self.agent(name)?;
        let mut run = self.last_run(name).unwrap_or_default();
        if run.conversation.is_empty() {
            run.conversation = uuid::Uuid::new_v4().to_string();
            run.folder = self.root.join(&agent.folder);
        }
        if name == MAIN {
            // Nobody chooses its model at a start, so its file decides, also for an old conversation.
            run.model.clone_from(&agent.model);
        }
        let prompt = run.prompt.take();
        self.save_run(name, &run)?;
        let place = run.checkout.as_ref().map(|c| {
            format!(
                "\nYour folder is a separate Git worktree of {} on the branch `{}`. Commit your work there.\n",
                c.repo.display(),
                c.branch
            )
        });
        let folder = self.run_dir(name);
        fs::write(
            folder.join("brigade.instructions.md"),
            self.instructions(&agent, place.as_deref())?,
        )?;
        let usage = folder.join("usage.json");
        if usage.exists() {
            fs::remove_file(&usage)?;
        }
        if let Ok(pane) = std::env::var("TMUX_PANE") {
            // Keep an error on the screen, and do not let the program change the name.
            for option in [["remain-on-exit", "failed"], ["allow-rename", "off"]] {
                let args = [&["set-option", "-w", "-t", &pane][..], &option].concat();
                tmux(&args)?;
            }
        }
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
            .env("BRIGADE_AGENT", name)
            .env("BRIGADE_ROOT", &self.root)
            .env("PATH", list("PATH", program, ":"))
            .env(extra, list(extra, &folder, ","))
            .args(["--allow-all", "--session-id", &run.conversation])
            .arg("--usage-output-file")
            .arg(&usage);
        if name != MAIN {
            // The user does not see a question in another window. It must be a message.
            copilot.arg("--no-ask-user");
            // A moving picture in the header would look like work.
            copilot.env("COPILOT_MASCOT_BLINK", "0");
            // Its messages go to other agents, so each finished turn is not news for the user.
            copilot.env("COPILOT_DISABLE_DESKTOP_NOTIFICATIONS", "1");
        }
        if let Some(model) = &run.model {
            copilot.args(["--model", model]);
        }
        copilot.args(&agent.args);
        if let Some(text) = prompt {
            copilot.args(["--interactive", &text]);
        }
        Err(copilot.exec()).context(
            "start the Copilot CLI; install it with `brew install --cask copilot-cli`, then run `copilot login`",
        )
    }
    pub fn cards(&self) -> Result<Vec<Card>> {
        let session = Session::find(self)?;
        let panes = session.map_or(Ok(Vec::new()), |s| s.panes())?;
        let entries = self.entries();
        // A copy is visible only while it is open.
        let agents = self.agents()?.into_iter().filter(|a| {
            let open = panes.iter().any(|p| p.agent == a.name);
            open || !self.is_copy(&a.name)
        });
        agents
            .map(|agent| {
                let pane = panes.iter().find(|p| p.agent == agent.name).cloned();
                let screen = pane.as_ref().map(tmux::screen).transpose()?;
                Ok(Card {
                    run: self.last_run(&agent.name).filter(|_| pane.is_some()),
                    waiting: self.waiting(&agent.name)?.len(),
                    since: entries
                        .iter()
                        .rev()
                        .find(|e| asked(e, &agent.name))
                        .map(|e| e.at),
                    owes: owed(&entries, &agent.name).is_some(),
                    screen: screen.unwrap_or_default(),
                    agent,
                    pane,
                })
            })
            .collect()
    }
}
fn asked(entry: &Entry, agent: &str) -> bool {
    entry.to == agent && matches!(entry.kind, Kind::Work | Kind::Message)
}
/// An agent as the list shows it.
pub struct Card {
    pub agent: Agent,
    pub pane: Option<Pane>,
    pub run: Option<Run>,
    pub screen: Vec<String>,
    /// Messages that are not in its terminal yet.
    pub waiting: usize,
    since: Option<i64>,
    /// It got work or a message, and has not sent a message since then.
    pub owes: bool,
}
fn duration(seconds: i64) -> String {
    match seconds {
        ..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    }
}
impl Card {
    pub fn state(&self) -> String {
        let Some(pane) = &self.pane else {
            return "not open".into();
        };
        if pane.failed {
            return "ended with an error".into();
        }
        if self.agent.name == MAIN {
            // The list is in the same window, so its activity says nothing.
            return "open".into();
        }
        if pane.quiet < 5 {
            let since = self.since.map(|at| format!(" {}", duration(now() - at)));
            return format!("working{}", since.unwrap_or_default());
        }
        format!("idle {}", duration(pane.quiet))
    }
    /// Copilot shows the credits of a session below its input line.
    pub fn credits(&self) -> Option<String> {
        let line = self.screen.iter().rev().find(|l| l.contains(" AIC used"))?;
        let (before, _) = line.split_once(" AIC used")?;
        let number = before.rsplit(' ').next()?;
        Some(format!("{number} AIC"))
    }
    /// Its work now, or what it does.
    pub fn details(&self) -> Vec<String> {
        let Some(run) = &self.run else {
            return vec![self.agent.does.clone()];
        };
        let mut lines = Vec::new();
        if self.agent.name == MAIN || run.work.is_empty() {
            lines.push(self.agent.does.clone());
        } else {
            lines.push(run.work.lines().next().unwrap_or_default().to_owned());
        }
        lines.extend(run.checkout.iter().map(|c| format!("branch {}", c.branch)));
        match self.waiting {
            0 => {}
            1 => lines.push("1 message waits until its input line is free".into()),
            n => lines.push(format!("{n} messages wait until its input line is free")),
        }
        lines
    }
}
