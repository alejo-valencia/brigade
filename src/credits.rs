//! The AI credits of the workspace.
use crate::project::Project;
use std::fs;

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
/// Copilot shows the credits of a conversation below its input line.
pub fn on_screen(screen: &[String]) -> Option<f64> {
    let line = screen.iter().rev().find(|l| l.contains(" AIC used"))?;
    let (before, _) = line.split_once(" AIC used")?;
    before.rsplit(' ').next()?.replace(',', "").parse().ok()
}

impl Project {
    /// The credits of a ticket, or of the user's session, with all of its conversations.
    pub fn credits(&self, name: &str) -> f64 {
        let mut run = self.run(name);
        let file = self.run_dir(name).join("usage.json");
        if let Ok(usage) = fs::read(file) {
            let usage: serde_json::Value = serde_json::from_slice(&usage).unwrap_or_default();
            let total = usage["totalNanoAiu"].as_f64().unwrap_or(0.0) / 1e9;
            run.credits = run.credits.max(total);
        }
        run.earlier + run.credits
    }
    /// What an older Brigade used in this folder.
    pub fn old_credits(&self) -> f64 {
        let text = fs::read_to_string(self.dir.join("run/old-credits"));
        text.ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0.0)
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
