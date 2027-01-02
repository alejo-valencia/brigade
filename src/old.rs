//! Move the files of Brigade 0.5 or older out of the way. It had a team with roles, and its
//! tickets had other states.
use crate::{project::Project, tickets::State, tmux::Session};
use anyhow::{ensure, Result};
use std::fs;

impl Project {
    /// The credits that the sessions of the old team used.
    fn count_old_credits(&self) -> f64 {
        let log = fs::read_to_string(self.dir.join("messages.jsonl")).unwrap_or_default();
        let ended = log.lines().filter_map(|line| {
            let entry: serde_json::Value = serde_json::from_str(line).ok()?;
            let text = entry["text"].as_str()?.strip_prefix("It used ")?;
            text.strip_suffix(" AI credits.")?.parse::<f64>().ok()
        });
        ended.sum()
    }
    pub fn move_old_files(&self) -> Result<()> {
        ensure!(
            Session::find(self)?.is_none(),
            "the old team is open. Wait until its work is complete, and close it with `brigade stop`"
        );
        let credits = self.count_old_credits();
        let old = self.dir.join("old");
        fs::create_dir_all(&old)?;
        for name in ["TEAM.md", "agents", "messages.jsonl", "run"] {
            let from = self.dir.join(name);
            if from.exists() {
                fs::rename(from, old.join(name))?;
            }
        }
        fs::create_dir_all(self.dir.join("run"))?;
        fs::write(self.dir.join("run/old-credits"), format!("{credits:.1}\n"))?;
        let _guard = self.guard()?;
        // The words of the old states mean nothing now, and a draft starts only if the user wants it.
        for ticket in self.tickets().iter().filter(|t| t.state.open()) {
            self.set_state(ticket, State::Draft)?;
        }
        Ok(())
    }
}
