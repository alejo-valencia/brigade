//! The AI credits of the team. The log has those of each session that ended, and Copilot shows those
//! of an open session on its screen.
use crate::{
    agents::{Card, Run},
    mail::{Entry, Kind},
    team::Team,
};
use anyhow::Result;
use std::fs;

/// The text of a log entry about a session that ended.
pub fn report(credits: f64) -> String {
    if credits < 0.05 {
        return String::new();
    }
    format!("It used {credits:.1} AI credits.")
}
fn reported(entry: &Entry) -> Option<f64> {
    let text = entry.text.strip_prefix("It used ")?;
    let number = text.strip_suffix(" AI credits.")?;
    number.parse().ok().filter(|_| entry.kind == Kind::Stop)
}
/// For example `9.5 AIC` or `16,483 AIC`.
pub fn aic(credits: f64) -> String {
    if credits < 999.95 {
        return format!("{credits:.1} AIC");
    }
    let digits = format!("{credits:.0}");
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text + " AIC"
}

impl Team {
    /// What Copilot wrote at the end of the last session: the total of its conversation.
    fn usage(&self, name: &str) -> Option<f64> {
        let text = fs::read(self.run_dir(name).join("usage.json")).ok()?;
        let usage: serde_json::Value = serde_json::from_slice(&text).ok()?;
        usage["totalNanoAiu"].as_f64().map(|n| n / 1e9)
    }
    /// The credits of the last session that are not in the log yet. The caller writes them there.
    pub fn settle(&self, name: &str) -> Result<Option<f64>> {
        let (Some(total), Some(mut run)) = (self.usage(name), self.last_run(name)) else {
            return Ok(None);
        };
        let used = total - run.credits;
        run.credits = total;
        self.save_run(name, &run)?;
        fs::remove_file(self.run_dir(name).join("usage.json"))?;
        Ok(Some(used))
    }
    /// Write the credits of a session that ended without `brigade stop` into the log.
    pub fn settle_late(&self, name: &str) -> Result<()> {
        match report(self.settle(name)?.unwrap_or_default()) {
            text if text.is_empty() => Ok(()),
            text => self.record(Kind::Stop, name, name, &text),
        }
    }
    /// The credits of each agent since the team exists, the largest first. An open copy such as
    /// `dev-2` has its own line. When it closes, its credits belong to `dev`.
    pub fn costs(&self, entries: &[Entry], cards: &[Card]) -> Result<Vec<(String, f64)>> {
        let mut costs: Vec<(String, f64)> = Vec::new();
        let mut add = |name: String, credits: f64| match costs.iter_mut().find(|c| c.0 == name) {
            Some(cost) => cost.1 += credits,
            None => costs.push((name, credits)),
        };
        for entry in entries {
            if let Some(credits) = reported(entry) {
                add(self.original(&entry.to), credits);
            }
        }
        for name in self.names()? {
            let card = cards.iter().find(|c| c.agent.name == name);
            let card = card.filter(|c| c.pane.is_some());
            let total = card.and_then(|c| c.session).or_else(|| self.usage(&name));
            let Some(total) = total else { continue };
            let before = self.last_run(&name).map_or(0.0, |r: Run| r.credits);
            let owner = card.map_or_else(|| self.original(&name), |_| name.clone());
            add(owner, (total - before).max(0.0));
        }
        costs.sort_by(|a, b| b.1.total_cmp(&a.1));
        Ok(costs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_number_of_credits_is_readable() {
        let texts = [0.0, 9.46, 999.9, 999.96, 16483.2, 1234567.0].map(aic);
        let expected = ["0.0", "9.5", "999.9", "1,000", "16,483", "1,234,567"];
        assert_eq!(texts, expected.map(|t| format!("{t} AIC")));
    }
}
