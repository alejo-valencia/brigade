//! Answers to the events of a live Copilot run. These checks are early and save credits. The
//! merge check on the exact commit stays the final guard, because a hook that times out is skipped.
use super::Host;
use crate::{
    drivers::{existing, TOOL_FOLDERS},
    ipc::HookCall,
};
use anyhow::{Context, Result};
use brigade_core::{
    config::Role,
    git,
    roles::When,
    store::{State, Task},
};
use serde_json::{json, Value};
use std::{
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

const REMINDERS: u8 = 2;

/// Something in a live run that only the operator can solve.
pub(super) struct Attention {
    pub text: String,
    question: bool,
    since: Instant,
}
impl Attention {
    pub fn question(text: String) -> Self {
        Self {
            text,
            question: true,
            since: Instant::now(),
        }
    }
    fn note(text: &str) -> Self {
        Self {
            question: false,
            ..Self::question(text.into())
        }
    }
    /// An agent can use several tools at the same time, so a finished tool does not prove that the
    /// question was answered. The screen does.
    pub fn over(&self, asking: bool) -> bool {
        self.question && !asking && self.since.elapsed() > Duration::from_secs(2)
    }
}
/// Copilot shows one of these lines below every question.
pub(super) fn asks(screen: &str) -> bool {
    [
        "enter to select",
        "enter to submit",
        "esc to cancel",
        "esc to decline",
    ]
    .iter()
    .any(|line| screen.contains(line))
}
/// Tools that read files. Every other tool with a path changes them.
const READERS: &[&str] = &["view", "grep", "glob"];

/// Resolve symlinks in the part of the path that exists. The rest must be plain names.
fn resolve(path: &Path) -> Option<PathBuf> {
    let base = path.ancestors().find(|p| p.exists())?;
    let rest = path.strip_prefix(base).ok()?;
    rest.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| Some(base.canonicalize().ok()?.join(rest)))?
}
impl Host {
    /// Why this run may not read `path`, if it may not. Copilot's file tools run outside the shell
    /// sandbox, so the same limits apply here.
    fn read_refusal(&self, t: &Task, path: &str) -> Result<Option<String>> {
        // A search pattern ends where its first wildcard starts.
        let plain = path.split(['*', '?', '[', '{']).next().unwrap_or_default();
        let plain = match plain.strip_prefix("~/") {
            Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
            None => plain.into(),
        };
        let own = match &t.repo {
            Some(repo) => self.ws.tree(repo, t.id),
            None => self.ws.run_dir(t.id).join("planning"),
        }
        .canonicalize()?;
        // A plan that follows a merge gets a copy of the repository that changed.
        let given = [own.clone(), self.ws.run_dir(t.id).join("source")];
        let given: Vec<_> = given.iter().filter_map(|p| p.canonicalize().ok()).collect();
        let mut open = given.clone();
        let agent = &self.cfg.agents[&t.agent];
        if !agent.role.plans() {
            open.push(std::env::temp_dir().canonicalize()?);
            let rules = [agent.role.name(), t.agent.as_str()];
            let custom = rules.iter().filter_map(|k| self.cfg.permissions.get(*k));
            let folders = custom.flat_map(|p| p.paths.iter().map(PathBuf::as_path));
            let folders = folders.chain(TOOL_FOLDERS.iter().map(Path::new));
            open.extend(folders.filter_map(|p| existing(p)?.canonicalize().ok()));
        }
        let allowed = resolve(&own.join(plain)).is_some_and(|p| {
            let ours = given.iter().any(|folder| p.starts_with(folder));
            ours || (open.iter().any(|folder| p.starts_with(folder))
                && !p.starts_with(&self.ws.dir))
        });
        Ok((!allowed).then(|| format!("{path} is outside your checkout and the tool folders")))
    }
    /// Why this run may not edit `path`, if it may not.
    fn edit_refusal(&self, t: &Task, path: &str) -> Result<Option<String>> {
        let role = &self.cfg.agents[&t.agent].role;
        if role.reviews() {
            let own = std::env::temp_dir().canonicalize()?;
            let probe = Path::new(path).is_absolute()
                && resolve(Path::new(path))
                    .is_some_and(|p| p.starts_with(&own) && !p.starts_with(&self.ws.root));
            return Ok((!probe).then(|| {
                format!(
                    "A reviewer does not change the checkout. Write your own test files in {}",
                    own.display()
                )
            }));
        }
        if *role != Role::Developer {
            return Ok(Some(format!("a {} run does not change files", role.name())));
        }
        let repo = t.repo.as_deref().context("missing task repository")?;
        let root = self.ws.tree(repo, t.id).canonicalize()?;
        let inside = resolve(&root.join(path)).and_then(|p| {
            let relative = p.strip_prefix(&root).ok()?.to_str()?.to_owned();
            git::in_scope(&t.scope, &relative).then_some(())
        });
        if inside.is_none() {
            return Ok(Some(format!(
                "{path} is outside the task scope {}",
                t.scope
            )));
        }
        let open = self.open_steps(t, When::Start)?;
        Ok((!open.is_empty()).then(|| {
            format!("finish these steps before you change files, and record each one with step_done: {}", open.join("; "))
        }))
    }
    pub(super) fn hook(&mut self, id: i64, call: HookCall) -> Result<Value> {
        let t = self.db.task(id)?;
        let active = t.state == State::Running;
        let deny = |why: &str| json!({"permissionDecision":"deny","permissionDecisionReason":format!("Brigade: {why}")});
        match call.event.as_str() {
            "status" => {
                if let Some(usage) = &call.usage {
                    self.db.record_usage(id, usage)?;
                }
                let spent = self.db.run_aic(id)?;
                let limit = self.cfg.limits.run_aic;
                if let Some(limit) = limit.filter(|l| active && spent >= *l) {
                    let why =
                        format!("credit limit reached: {spent:.1} of {limit} AIC for one run");
                    self.stop_run(id, &why)?;
                }
                let limit = limit.map(|l| format!(" of {l}")).unwrap_or_default();
                Ok(
                    json!({"line":format!("Brigade task {id} ({}) | {spent:.1}{limit} AIC",t.agent)}),
                )
            }
            "preToolUse" => {
                if !active {
                    return Ok(deny("this task has ended. Stop now."));
                }
                self.idle.remove(&id);
                let reads = call.tool.as_deref().is_some_and(|t| READERS.contains(&t));
                for path in &call.paths {
                    let refusal = if reads {
                        self.read_refusal(&t, path)?
                    } else {
                        self.edit_refusal(&t, path)?
                    };
                    if let Some(why) = refusal {
                        self.db.event(id, "tool.blocked", &why)?;
                        return Ok(deny(&why));
                    }
                }
                Ok(json!({}))
            }
            "postToolUse" if active => {
                if let Some(command) = &call.command {
                    let result = call.result.as_deref().unwrap_or_default();
                    self.db.record_command(id, command, result)?;
                }
                let noticed = self.noticed.get(&id).copied().unwrap_or_default();
                let Some((last, count, from)) = self.db.unread(&t.agent, noticed)? else {
                    return Ok(json!({}));
                };
                self.noticed.insert(id, last);
                Ok(
                    json!({"additionalContext":format!("Brigade: {count} unread message(s) from {from}. Read them with inbox_read before you continue.")}),
                )
            }
            "notification" if active => {
                if let Some(message) = call.message {
                    self.attention.insert(id, Attention::question(message));
                }
                Ok(json!({}))
            }
            "errorOccurred" if active => {
                self.provider_error(id, call.message.as_deref().unwrap_or("unknown error"))?;
                Ok(json!({}))
            }
            "agentStop" => {
                if !active {
                    if let Some(retire) = self.retiring.get_mut(&id) {
                        retire.turn_ended = true;
                    }
                    return Ok(json!({}));
                }
                // The operator is steering this run, so its pauses are theirs to answer.
                if self.sessions.get(&id).is_some_and(|s| s.attached()) {
                    return Ok(json!({}));
                }
                let sent = self.reminders.entry(id).or_default();
                if *sent < REMINDERS {
                    *sent += 1;
                    self.db
                        .event(id, "run.reminded", "stopped without submitting")?;
                    return Ok(
                        json!({"decision":"block","reason":"Brigade: this task is not submitted. Finish the work and call task_submit. If you cannot finish, send the blocker to your PM or the master with message_send, then call task_cancel for this task."}),
                    );
                }
                let note = "stopped without submitting; attach and steer it, or cancel the task";
                self.attention.insert(id, Attention::note(note));
                Ok(json!({}))
            }
            _ => Ok(json!({})),
        }
    }
}
