//! Texts that go to a person or into the terminal of an agent, and the log.
use crate::{
    project::Project,
    tmux::{now, Session},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    process::Command,
};

/// A line of the log.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub at: i64,
    pub ticket: String,
    /// For example `started`.
    pub what: String,
    pub text: String,
}

impl Project {
    pub fn record(&self, ticket: &str, what: &str, text: &str) -> Result<()> {
        let entry = Entry {
            at: now(),
            ticket: ticket.into(),
            what: what.into(),
            text: text.into(),
        };
        let mut line = serde_json::to_vec(&entry)?;
        line.push(b'\n');
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("log.jsonl"))?;
        // One write keeps the lines of different programs apart.
        Ok(log.write_all(&line)?)
    }
    pub fn entries(&self) -> Vec<Entry> {
        let text = fs::read_to_string(self.dir.join("log.jsonl")).unwrap_or_default();
        let entries = text.lines().map(serde_json::from_str);
        entries.filter_map(Result::ok).collect()
    }
    /// Show a notification. If nobody is at the terminal, the list still shows the same fact.
    pub fn notify(&self, text: &str) -> Result<()> {
        let line: Vec<_> = text.split_whitespace().collect();
        let text: String = line.join(" ").chars().take(200).collect();
        if !cfg!(target_os = "macos") {
            if let Some(session) = Session::find(self)? {
                session.notify(&format!("Brigade: {text}"))?;
            }
            return Ok(());
        }
        // The text is an argument, not a part of the script.
        let script = [
            "on run argv",
            "display notification (item 1 of argv) with title \"Brigade\"",
            "end run",
        ];
        let args = script.iter().flat_map(|line| ["-e", line]);
        let status = Command::new("osascript").args(args).arg(&text).status();
        ensure!(
            status.context("show a notification")?.success(),
            "the notification failed"
        );
        Ok(())
    }
    /// Keep a text for a terminal until its input line is free.
    pub fn post(&self, number: &str, text: &str) -> Result<()> {
        let folder = self.dir.join("run/waiting");
        fs::create_dir_all(&folder)?;
        // Other control characters would be keys in the terminal.
        let plain = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
        let text: String = text.chars().filter(plain).collect();
        // The names sort by time.
        let id = uuid::Uuid::now_v7();
        Ok(fs::write(folder.join(format!("{number}.{id}")), text)?)
    }
    /// Files with texts for a ticket that are not in its terminal yet, oldest first.
    fn waiting(&self, number: &str) -> Vec<PathBuf> {
        let folder = fs::read_dir(self.dir.join("run/waiting"));
        let files = folder.into_iter().flatten().flatten().map(|f| f.path());
        let mut files: Vec<_> = files
            .filter(|f| f.file_stem().is_some_and(|name| name == number))
            .collect();
        files.sort();
        files
    }
    /// Take the texts that were not delivered, for the next start of the agent.
    pub fn take_waiting(&self, number: &str) -> Result<String> {
        let files = self.waiting(number);
        let texts = files.iter().map(fs::read_to_string);
        let text = texts.collect::<std::io::Result<Vec<_>>>()?.join("\n\n");
        for file in files {
            fs::remove_file(file)?;
        }
        Ok(text)
    }
    /// Type all waiting texts into the terminal of a ticket, if nobody types there now. Only the
    /// queue calls this, so nothing is typed two times.
    pub fn deliver(&self, session: &Session, number: &str) -> Result<()> {
        let files = self.waiting(number);
        if files.is_empty() {
            return Ok(());
        }
        let texts = files.iter().map(fs::read_to_string);
        let text = texts.collect::<std::io::Result<Vec<_>>>()?.join("\n\n");
        let Some(pane) = session.pane(number)? else {
            return Ok(());
        };
        if session.deliver(&pane, &text)? {
            for file in files {
                fs::remove_file(file)?;
            }
        }
        Ok(())
    }
}
