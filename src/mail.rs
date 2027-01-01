//! Messages between agents, and between the user and agents.
use crate::{
    team::{Team, MAIN, USER},
    tmux::{now, Session},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::PathBuf,
    process::Command,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The first text for an agent that was started.
    Work,
    Message,
    /// A message that needs no answer.
    Info,
    /// The agent stopped without an answer, and Brigade told somebody.
    Silent,
    Stop,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub at: i64,
    pub kind: Kind,
    pub from: String,
    pub to: String,
    pub text: String,
}
/// The agent that runs this command, or the user.
pub fn sender() -> String {
    std::env::var("BRIGADE_AGENT").unwrap_or_else(|_| USER.into())
}

impl Team {
    pub fn record(&self, kind: Kind, from: &str, to: &str, text: &str) -> Result<()> {
        let entry = Entry {
            at: now(),
            kind,
            from: from.into(),
            to: to.into(),
            text: text.into(),
        };
        let mut line = serde_json::to_vec(&entry)?;
        line.push(b'\n');
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("messages.jsonl"))?;
        // One write keeps the lines of different agents apart.
        Ok(log.write_all(&line)?)
    }
    pub fn entries(&self) -> Vec<Entry> {
        let text = fs::read_to_string(self.dir.join("messages.jsonl")).unwrap_or_default();
        let entries = text.lines().map(serde_json::from_str);
        entries.filter_map(Result::ok).collect()
    }
    /// Send a message. Returns what happened to it.
    pub fn send(&self, to: &str, text: &str, kind: Kind) -> Result<String> {
        ensure!(!text.trim().is_empty(), "the message is empty");
        let from = sender();
        if to == USER {
            self.record(kind, &from, to, text)?;
            return Ok(if self.notify(&from, text)? {
                "The user got a notification.".into()
            } else {
                "The user is not at the terminal now. The message stays in the list.".into()
            });
        }
        self.agent(to)?;
        ensure!(to != from, "this message is for yourself");
        let session = Session::find(self)?.context("the team is not open; run `brigade`")?;
        session.pane(to)?.with_context(|| {
            format!("{to} is not open; start it with `brigade start {to} \"<work>\"`")
        })?;
        self.record(kind, &from, to, text)?;
        self.queue(to, &format!("Message from {from}:\n{}", text.trim()))?;
        self.deliver(&session, to)?;
        Ok(if self.waiting(to)?.is_empty() {
            format!("Sent to {to}.")
        } else {
            format!("{to} gets it when its input line is free.")
        })
    }
    /// Show a notification. Returns false if nobody can see it now.
    fn notify(&self, from: &str, text: &str) -> Result<bool> {
        // For the user, the main agent is Brigade itself.
        let title = match from {
            MAIN => "Brigade".into(),
            other => format!("Brigade: {other}"),
        };
        let text: String = text.chars().take(200).collect();
        if !cfg!(target_os = "macos") {
            let session = Session::find(self)?;
            return session.map_or(Ok(false), |s| s.notify(&format!("{title}: {text}")));
        }
        // The text is an argument, not a part of the script.
        let script = [
            "on run argv",
            "display notification (item 1 of argv) with title (item 2 of argv)",
            "end run",
        ];
        let args = script.iter().flat_map(|line| ["-e", line]);
        let mut command = Command::new("osascript");
        let status = command.args(args).args([&text, &title]).status();
        ensure!(
            status.context("show a notification")?.success(),
            "the notification failed"
        );
        Ok(true)
    }
    fn queue(&self, to: &str, text: &str) -> Result<()> {
        let folder = self.dir.join("run/waiting");
        fs::create_dir_all(&folder)?;
        // Other control characters would be keys in the terminal.
        let plain = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
        let text: String = text.chars().filter(plain).collect();
        // The names sort by time.
        let id = uuid::Uuid::now_v7();
        Ok(fs::write(folder.join(format!("{to}.{id}")), text)?)
    }
    /// Files with messages for an agent that are not in its terminal yet, oldest first.
    pub fn waiting(&self, to: &str) -> Result<Vec<PathBuf>> {
        let Ok(folder) = fs::read_dir(self.dir.join("run/waiting")) else {
            return Ok(Vec::new());
        };
        let mut files = folder
            .map(|f| Ok(f?.path()))
            .collect::<Result<Vec<PathBuf>>>()?;
        files.retain(|f| f.file_stem().is_some_and(|name| name == to));
        files.sort();
        Ok(files)
    }
    /// Type all waiting messages of an agent into its terminal, if nobody types there now.
    pub fn deliver(&self, session: &Session, to: &str) -> Result<()> {
        if self.waiting(to)?.is_empty() {
            return Ok(());
        }
        let lock = File::create(self.dir.join("run/lock"))?;
        lock.lock()?;
        let files = self.waiting(to)?;
        let texts = files.iter().map(fs::read_to_string);
        let text = texts.collect::<std::io::Result<Vec<_>>>()?.join("\n\n");
        let Some(pane) = session.pane(to)?.filter(|_| !files.is_empty()) else {
            return Ok(());
        };
        if session.deliver(&pane, &text)? {
            for file in files {
                fs::remove_file(file)?;
            }
        }
        Ok(())
    }
    /// Tell the agent that gave the work about an agent that stopped without an answer.
    pub fn report_silence(&self, session: &Session, agent: &str, screen: &str) -> Result<()> {
        let entries = self.entries();
        let Some(last) = owed(&entries, agent) else {
            return Ok(());
        };
        let open = last.from != USER && session.pane(&last.from)?.is_some();
        let to = if open { &last.from } else { MAIN };
        self.record(Kind::Silent, agent, to, "stopped without an answer")?;
        let asked: String = last.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let more = if asked.chars().count() > 200 {
            "…"
        } else {
            ""
        };
        let asked: String = asked.chars().take(200).collect();
        let from = &last.from;
        let text = format!(
            "Automatic note: {agent} stopped and did not answer this message from {from}:\n\"{asked}{more}\"\n\nThis is the end of its screen:\n\n{screen}\n\nIf its work is not complete, send it a message. If this message needed no answer, do nothing now, and use `brigade send --no-answer` for such messages."
        );
        self.queue(to, &text)?;
        self.deliver(session, to)
    }
}
/// The work or message that an agent has not answered yet.
pub fn owed<'a>(entries: &'a [Entry], agent: &str) -> Option<&'a Entry> {
    let about = |e: &&Entry| e.from == agent || (e.to == agent && e.kind != Kind::Info);
    let last = entries.iter().rev().find(about)?;
    let asks = matches!(last.kind, Kind::Work | Kind::Message);
    (last.to == agent && asks).then_some(last)
}
/// An agent did nothing for `patience` seconds after the work or message that it owes an answer for.
/// Its terminal can be quiet for a long time before that, and this does not count.
pub fn silent(asked: i64, now: i64, quiet: i64, patience: i64) -> bool {
    quiet.min(now - asked) >= patience
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_owes_an_answer_until_it_sends_a_message() {
        let entry = |kind, from: &str, to: &str| Entry {
            at: 0,
            kind,
            from: from.into(),
            to: to.into(),
            text: String::new(),
        };
        let mut log = vec![entry(Kind::Work, "main", "web-dev")];
        assert_eq!(owed(&log, "web-dev").unwrap().from, "main");
        assert!(owed(&log, "main").is_none());
        log.push(entry(Kind::Message, "web-dev", "main"));
        assert!(owed(&log, "web-dev").is_none());
        log.push(entry(Kind::Message, "main", "web-dev"));
        assert!(owed(&log, "web-dev").is_some());
        // One note for each silence, also if nothing changes later.
        log.push(entry(Kind::Silent, "web-dev", "main"));
        assert!(owed(&log, "web-dev").is_none());
        log.push(entry(Kind::Message, "main", "web-dev"));
        log.push(entry(Kind::Stop, "main", "web-dev"));
        assert!(owed(&log, "web-dev").is_none());
    }

    #[test]
    fn a_message_that_needs_no_answer_changes_nothing_for_its_receiver() {
        let entry = |kind, from: &str, to: &str| Entry {
            at: 0,
            kind,
            from: from.into(),
            to: to.into(),
            text: String::new(),
        };
        let mut log = vec![
            entry(Kind::Work, "main", "web-dev"),
            entry(Kind::Info, "main", "web-dev"),
        ];
        // The work is still open.
        assert_eq!(owed(&log, "web-dev").unwrap().kind, Kind::Work);
        // A report is an answer, also if it needs no answer itself.
        log.push(entry(Kind::Info, "web-dev", "main"));
        assert!(owed(&log, "web-dev").is_none());
        log.push(entry(Kind::Info, "main", "web-dev"));
        assert!(owed(&log, "web-dev").is_none());
    }

    #[test]
    fn the_time_before_a_message_is_not_silence() {
        // The agent waited for ten minutes, and the message came two seconds ago.
        assert!(!silent(1000, 1002, 600, 20));
        assert!(!silent(1000, 1060, 5, 20));
        assert!(silent(1000, 1025, 21, 20));
    }
}
