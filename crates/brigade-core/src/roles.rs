//! Instructions that a team writes for its agents, with steps that Brigade enforces.
use crate::config::{label, Workspace};
use crate::git;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum When {
    /// Before the first change to a file.
    Start,
    Submit,
}
/// One required step, for example `start-1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub id: String,
    pub when: When,
    pub text: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Instructions {
    pub text: String,
    pub steps: Vec<Step>,
}
impl Instructions {
    /// List items below a heading "Before you start" or "Before you submit" are required steps.
    pub fn parse(text: &str) -> Self {
        let mut when = None;
        let mut steps: Vec<Step> = Vec::new();
        for line in text.lines() {
            let line = line.trim_end();
            if let Some(heading) = line.strip_prefix('#') {
                let heading = heading.trim_start_matches('#').trim().to_lowercase();
                when = match heading.trim_end_matches(':') {
                    "before you start" => Some(When::Start),
                    "before you submit" => Some(When::Submit),
                    _ => None,
                };
                continue;
            }
            let Some(when) = when else { continue };
            let number = line.trim_start_matches(|c: char| c.is_ascii_digit());
            let item = ["- ", "* "]
                .iter()
                .find_map(|p| line.strip_prefix(p))
                .or_else(|| (number.len() < line.len()).then(|| number.strip_prefix(". "))?);
            if let Some(item) = item {
                let name = if when == When::Start {
                    "start"
                } else {
                    "submit"
                };
                let count = steps.iter().filter(|s| s.when == when).count() + 1;
                steps.push(Step {
                    id: format!("{name}-{count}"),
                    when,
                    text: item.trim().into(),
                });
            } else if line.starts_with(' ') && !line.trim().is_empty() {
                if let Some(step) = steps.last_mut().filter(|s| s.when == when) {
                    step.text.push(' ');
                    step.text.push_str(line.trim());
                }
            }
        }
        Self {
            text: text.trim().into(),
            steps,
        }
    }
}
impl Workspace {
    fn role_path(&self, name: &str) -> Result<std::path::PathBuf> {
        ensure!(label(name), "invalid role file name {name:?}");
        Ok(self.dir.join("roles").join(format!("{name}.md")))
    }
    /// `None` if the team has not written instructions with this name.
    pub fn instructions(&self, name: &str) -> Result<Option<Instructions>> {
        let path = self.role_path(name)?;
        if !path.is_file() {
            return Ok(None);
        }
        let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        Ok(Some(Instructions::parse(&text)))
    }
    pub fn write_instructions(&self, name: &str, text: &str) -> Result<Instructions> {
        ensure!(
            !text.trim().is_empty() && text.len() <= 16 * 1024,
            "instructions must be 1 byte to 16 KiB"
        );
        let path = self.role_path(name)?;
        fs::create_dir_all(self.dir.join("roles"))?;
        if fs::read_to_string(&path).ok().as_deref() != Some(text) {
            fs::write(&path, text)?;
            let relative = format!("roles/{name}.md");
            git::config_commit(
                &self.dir,
                &[&relative],
                &format!("Update {name} instructions"),
            )?;
        }
        Ok(Instructions::parse(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_items_below_the_two_headings_are_required_steps() {
        let i = Instructions::parse(
            "# iOS developer\n- Use SwiftUI.\n\n## Before you start\n1. Read docs/contract.md\n   and its changes.\n2. Run the tests.\n\n## Style\n- Short names\n## Before you submit:\n- Compare with the web app.\n",
        );
        let steps: Vec<_> = i
            .steps
            .iter()
            .map(|s| (s.id.as_str(), s.text.as_str()))
            .collect();
        assert_eq!(
            steps,
            [
                ("start-1", "Read docs/contract.md and its changes."),
                ("start-2", "Run the tests."),
                ("submit-1", "Compare with the web app.")
            ]
        );
        assert!(i.text.contains("Use SwiftUI"));
    }
}
