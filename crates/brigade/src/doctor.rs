//! Find setup problems before an agent spends credits on them.
use anyhow::{bail, Result};
use brigade_core::{
    config::{Driver, Role, Settings, Workspace},
    git,
};
use serde::Serialize;
use std::{path::Path, process::Command};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    Ok,
    Warning,
    Problem,
}
#[derive(Serialize)]
struct Finding {
    level: Level,
    check: String,
    detail: String,
}
/// Copilot versions that the real-CLI tests of this release passed on.
const TESTED: (u32, u32) = (123, 126);

fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    out.status.success().then_some(text)
}
fn numbers(version: &str) -> Vec<u32> {
    let digits = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty());
    digits.map_while(|s| s.parse().ok()).collect()
}
struct Report(Vec<Finding>);
impl Report {
    fn add(&mut self, level: Level, check: impl Into<String>, detail: impl Into<String>) {
        self.0.push(Finding {
            level,
            check: check.into(),
            detail: detail.into(),
        });
    }
    fn tools(&mut self) {
        let git = output("git", &["--version"]);
        match git.as_deref().map(numbers) {
            Some(v) if v >= vec![2, 40] => self.add(Level::Ok, "Git", git.unwrap_or_default()),
            Some(_) => self.add(
                Level::Problem,
                "Git",
                format!(
                    "{} is too old; install Git 2.40 or later",
                    git.unwrap_or_default()
                ),
            ),
            None => self.add(
                Level::Problem,
                "Git",
                "not found; install the Xcode command line tools",
            ),
        }
    }
    fn copilot(&mut self) {
        let Some(version) = output("copilot", &["--no-auto-update", "--version"]) else {
            self.add(
                Level::Problem,
                "Copilot CLI",
                "not found on PATH; install it with `brew install --cask copilot-cli`, then run `copilot login`",
            );
            return;
        };
        let version = version.lines().next().unwrap_or_default().to_owned();
        match numbers(&version).as_slice() {
            [1, 0, patch, ..] if (TESTED.0..=TESTED.1).contains(patch) => {
                self.add(Level::Ok, "Copilot CLI", version)
            }
            _ => self.add(
                Level::Warning,
                "Copilot CLI",
                format!(
                    "{version}: this Brigade release was tested with 1.0.{} to 1.0.{}",
                    TESTED.0, TESTED.1
                ),
            ),
        }
        let home = std::env::var_os("HOME").unwrap_or_default();
        let config = std::fs::read_to_string(Path::new(&home).join(".copilot/config.json"));
        // Copilot keeps the credential in the Keychain and the account name in this file.
        if !config.is_ok_and(|c| c.contains("\"login\"")) {
            self.add(
                Level::Warning,
                "Copilot sign-in",
                "no signed-in account found; run `copilot login`",
            );
        }
    }
    fn workspace(&mut self, ws: &Workspace, cfg: &Settings) {
        for (name, repo) in &cfg.repos {
            let path = ws.root.join(&repo.path);
            let check = format!("Repository {name}");
            if repo.gate.is_empty() {
                self.add(
                    Level::Problem,
                    &check,
                    format!("no test command, so nothing can merge; run `brigade config gate {name} -- <command>`"),
                );
            }
            match git::base(&path, &repo.branch) {
                Err(_) => self.add(
                    Level::Problem,
                    &check,
                    format!("branch {} has no commit yet", repo.branch),
                ),
                Ok(_) => {
                    if git::branch(&path).ok().as_deref() != Some(&repo.branch) {
                        self.add(
                            Level::Warning,
                            &check,
                            format!("check out {} before you merge", repo.branch),
                        );
                    }
                    if git::clean(&path).is_err() {
                        self.add(
                            Level::Warning,
                            &check,
                            "has uncommitted files; a merge needs a clean checkout",
                        );
                    }
                    if let Err(e) = git::check_supported(&path, &repo.branch) {
                        self.add(Level::Problem, &check, format!("{e:#}"));
                    } else if !repo.gate.is_empty() {
                        self.add(
                            Level::Ok,
                            &check,
                            format!("tests with `{}`", repo.gate.join(" ")),
                        );
                    }
                }
            }
            if cfg.reviewers(name).is_empty() {
                self.add(
                    Level::Warning,
                    &check,
                    "has no QA agent, so nobody checks its changes",
                );
            }
        }
        for (driver, policy) in &cfg.model_selection {
            let (active, pinned) = cfg.selection_scope(driver);
            if active.is_empty() {
                self.add(
                    Level::Warning,
                    "Model selection",
                    format!("the {driver} catalog is not used, because these profiles are pinned: {pinned:?}"),
                );
            } else {
                let models: Vec<_> = policy.models.keys().cloned().collect();
                self.add(Level::Ok, "Model selection", models.join(", "));
            }
        }
        let limits = &cfg.limits;
        if limits.run_aic.is_none() || limits.day_aic.is_none() {
            self.add(
                Level::Warning,
                "Credit limits",
                "no limit for a run or a day; add `limits: {run_aic: 100, goal_aic: 500, day_aic: 2000}` with `brigade config apply`",
            );
        }
        let open: Vec<_> = cfg
            .agents
            .iter()
            .filter(|(id, a)| {
                let rules = [a.role.name(), id.as_str()];
                matches!(a.role, Role::Developer | Role::Qa)
                    && rules
                        .iter()
                        .filter_map(|k| cfg.permissions.get(*k))
                        .any(|p| p.sandbox == Some(false))
            })
            .map(|(id, _)| id.as_str())
            .collect();
        if !open.is_empty() {
            self.add(
                Level::Warning,
                "Sandbox",
                format!(
                    "off for {}; their shell commands can read your files",
                    open.join(", ")
                ),
            );
        }
    }
}
pub fn run(cwd: &Path, json: bool) -> Result<()> {
    let mut report = Report(Vec::new());
    report.tools();
    let ws = Workspace::find(cwd).ok();
    let cfg = ws.as_ref().map(Workspace::load);
    let copilot = match &cfg {
        Some(Ok(cfg)) => cfg.agents.values().any(|a| a.driver == Driver::Copilot),
        _ => true,
    };
    if copilot {
        report.copilot();
    }
    match (&ws, &cfg) {
        (Some(ws), Some(Ok(cfg))) => report.workspace(ws, cfg),
        (Some(_), Some(Err(e))) => report.add(Level::Problem, "Workspace", format!("{e:#}")),
        _ => report.add(
            Level::Warning,
            "Workspace",
            "not created yet; run `brigade init` in the folder that contains your repositories",
        ),
    }
    if json {
        println!("{}", serde_json::to_string(&report.0)?);
    } else {
        for f in &report.0 {
            let mark = match f.level {
                Level::Ok => "ok      ",
                Level::Warning => "warning ",
                Level::Problem => "PROBLEM ",
            };
            println!("{mark} {}: {}", f.check, f.detail);
        }
    }
    let problems = report
        .0
        .iter()
        .filter(|f| f.level == Level::Problem)
        .count();
    if problems > 0 {
        bail!("{problems} problem(s) to correct before work can start");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions_compare_by_number() {
        let v = super::numbers;
        assert_eq!(v("GitHub Copilot CLI 1.0.123-2"), [1, 0, 123, 2]);
        assert!(v("git version 2.56.0.vfs.0.4") >= vec![2, 40]);
        assert!(v("git version 2.9.1") < vec![2, 40]);
    }
}
