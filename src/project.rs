//! The files of a workspace: its settings, its rules, and how a new one starts.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
};

/// The session that the user talks with.
pub const MAIN: &str = "main";

pub struct Project {
    pub root: PathBuf,
    pub dir: PathBuf,
}
/// `.brigade/settings.yml`
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Tickets that run at the same time.
    pub agents: usize,
    /// AI credits for one ticket. At this point, Brigade asks the user.
    pub limit: u32,
    pub model: Option<String>,
    /// More options of the Copilot CLI for the tickets.
    pub args: Vec<String>,
    /// The same for the session that the user talks with.
    pub main_args: Vec<String>,
    /// The key is the folder, from the folder that contains `.brigade`.
    repositories: BTreeMap<String, Option<Repository>>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            agents: 3,
            limit: 200,
            model: None,
            args: Vec::new(),
            main_args: Vec::new(),
            repositories: BTreeMap::new(),
        }
    }
}
/// Shell commands for one repository.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Repository {
    /// Prepares a new checkout.
    pub setup: Option<String>,
    /// Must pass before a merge.
    pub check: Option<String>,
    /// Runs after a merge.
    pub publish: Option<String>,
}
impl Settings {
    fn parse(text: &str) -> Result<Self> {
        // A file with only comments is empty for YAML.
        let settings: Option<Self> = serde_yaml_ng::from_str(text)?;
        let settings = settings.unwrap_or_default();
        ensure!(settings.agents > 0, "`agents` must be 1 or more");
        ensure!(settings.limit >= 30, "`limit` must be 30 or more");
        Ok(settings)
    }
    pub fn repository(&self, folder: &str) -> Repository {
        let found = self.repositories.get(folder).cloned();
        found.flatten().unwrap_or_default()
    }
    pub fn folders(&self) -> Vec<&str> {
        self.repositories.keys().map(String::as_str).collect()
    }
}

/// Git repositories below a folder, at most four levels down.
fn repositories(root: &Path, folder: &Path, depth: usize, found: &mut Vec<PathBuf>) -> Result<()> {
    if folder.join(".git").exists() {
        found.push(folder.strip_prefix(root)?.into());
        return Ok(());
    }
    if depth == 4 {
        return Ok(());
    }
    for item in fs::read_dir(folder)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        let skip = name.starts_with('.')
            || matches!(
                name.as_str(),
                "node_modules" | "target" | "vendor" | "build"
            );
        if item.file_type()?.is_dir() && !skip {
            repositories(root, &item.path(), depth + 1, found)?;
        }
    }
    Ok(())
}
/// The usual commands for the files in a repository. The user can correct them.
fn guess(folder: &Path) -> Repository {
    let has = |name: &str| folder.join(name).exists();
    let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap_or_default();
    let commands = |setup: Option<&str>, check: Option<&str>| Repository {
        setup: setup.map(Into::into),
        check: check.map(Into::into),
        publish: None,
    };
    if has("package.json") {
        let package: serde_json::Value =
            serde_json::from_str(&read("package.json")).unwrap_or_default();
        let test = package["scripts"]["test"].as_str().unwrap_or_default();
        // `npm init` writes a script that only fails.
        let tests = !test.is_empty() && !test.contains("no test specified");
        let (setup, check) = if has("pnpm-lock.yaml") {
            (Some("pnpm install --frozen-lockfile"), "pnpm test")
        } else if has("yarn.lock") {
            (Some("yarn install --frozen-lockfile"), "yarn test")
        } else {
            (has("package-lock.json").then_some("npm ci"), "npm test")
        };
        return commands(setup, tests.then_some(check));
    }
    let check = if has("Cargo.toml") {
        Some("cargo test")
    } else if has("Package.swift") {
        Some("swift test")
    } else if has("go.mod") {
        Some("go test ./...")
    } else if has("uv.lock") {
        Some("uv run pytest")
    } else if read("Makefile").lines().any(|l| l.starts_with("test:")) {
        Some("make test")
    } else {
        None
    };
    commands(None, check)
}
fn settings_file(found: &[(String, Repository)]) -> Result<String> {
    let mut text = String::from(include_str!("templates/settings.yml"));
    if found.is_empty() {
        text.push_str("repositories: {}\n");
        return Ok(text);
    }
    text.push_str("repositories:\n");
    for (folder, commands) in found {
        text.push_str(&format!("  {}:\n", serde_json::to_string(folder)?));
        for (name, command, example) in [
            ("setup", &commands.setup, "npm ci"),
            ("check", &commands.check, "npm test"),
            ("publish", &commands.publish, "git push"),
        ] {
            text.push_str(&match command {
                Some(command) => format!("    {name}: {command}\n"),
                None => format!("    # {name}: {example}\n"),
            });
        }
    }
    Ok(text)
}

impl Project {
    pub fn at(root: PathBuf) -> Self {
        Self {
            dir: root.join(".brigade"),
            root,
        }
    }
    fn above(file: &str) -> Result<Option<Self>> {
        let here = std::env::current_dir()?.canonicalize()?;
        // A checkout of a ticket can contain a copy of these files.
        let copy = |p: &Path| p.components().any(|c| c.as_os_str() == ".brigade");
        let mut folders = here.ancestors();
        let root = folders.find(|p| p.join(".brigade").join(file).is_file() && !copy(p));
        Ok(root.map(|r| Self::at(r.into())))
    }
    pub fn find() -> Result<Option<Self>> {
        if let Some(root) = std::env::var_os("BRIGADE_ROOT") {
            return Ok(Some(Self::at(root.into())));
        }
        Self::above("settings.yml")
    }
    /// A folder with the files of Brigade 0.5 or older.
    pub fn find_old() -> Result<Option<Self>> {
        Self::above("TEAM.md")
    }
    pub fn settings(&self) -> Result<Settings> {
        let text =
            fs::read_to_string(self.dir.join("settings.yml")).context("read settings.yml")?;
        Settings::parse(&text).context(".brigade/settings.yml")
    }
    /// Create the files of a workspace. Returns its repositories with the commands that Brigade
    /// found.
    pub fn init(root: &Path) -> Result<(Self, Vec<(String, Repository)>)> {
        let project = Self::at(root.canonicalize()?);
        let dir = &project.dir;
        ensure!(
            !dir.join("settings.yml").exists(),
            "this folder is ready already; change the files in {}",
            dir.display()
        );
        if dir.join("TEAM.md").exists() {
            project.move_old_files()?;
        }
        let mut repos = Vec::new();
        repositories(&project.root, &project.root, 0, &mut repos)?;
        repos.sort();
        let found = repos.iter().map(|repo| {
            let name = repo.to_string_lossy().into_owned();
            let name = if name.is_empty() { ".".into() } else { name };
            (name, guess(&project.root.join(repo)))
        });
        let found: Vec<_> = found.collect();
        fs::create_dir_all(dir.join("tickets"))?;
        fs::write(
            dir.join(".gitignore"),
            "/log.jsonl\n/old/\n/run/\n/tickets/\n/worktrees/\n",
        )?;
        if !dir.join("RULES.md").exists() {
            fs::write(dir.join("RULES.md"), include_str!("templates/RULES.md"))?;
        }
        // This file makes the folder a workspace, so it comes last.
        fs::write(dir.join("settings.yml"), settings_file(&found)?)?;
        Ok((project, found))
    }
    /// The folder of a ticket. Some programs show a path such as `/work/.` as it is.
    pub fn folder(&self, name: &str) -> PathBuf {
        match name {
            "." => self.root.clone(),
            name => self.root.join(name),
        }
    }
    /// Each ticket, and the session of the user, has a folder for the files of Brigade.
    pub fn run_dir(&self, name: &str) -> PathBuf {
        self.dir.join("run").join(name)
    }
    /// Only one program at a time changes a ticket. Keep this for a short time only.
    pub fn guard(&self) -> Result<File> {
        let folder = self.dir.join("run");
        fs::create_dir_all(&folder)?;
        let file = File::create(folder.join("lock"))?;
        file.lock()?;
        Ok(file)
    }
    /// Everything that a session must know. Copilot keeps this text for the whole session.
    pub fn instructions(&self, name: &str, place: &str) -> Result<String> {
        let rules = fs::read_to_string(self.dir.join("RULES.md")).unwrap_or_default();
        let settings = self.settings()?;
        let text = if name == MAIN {
            let line = |folder: &&str| {
                let commands = settings.repository(folder);
                let part = |name: &str, command: Option<String>| match command {
                    Some(command) => format!("{name}: `{command}`"),
                    None => format!("{name}: none"),
                };
                format!(
                    "- `{folder}`: {}, {}",
                    part("check", commands.check),
                    part("publish", commands.publish)
                )
            };
            let folders: Vec<_> = settings.folders().iter().map(line).collect();
            include_str!("templates/main.md")
                .replace("{folders}", &folders.join("\n"))
                .replace("{agents}", &settings.agents.to_string())
        } else {
            include_str!("templates/agent.md")
                .replace("{number}", name)
                .replace("{place}", place)
        };
        Ok(format!(
            "---\napplyTo: \"**\"\n---\n{}\n\n# Rules of this workspace\n\n{}\n",
            text.replace("{root}", &self.root.to_string_lossy()).trim(),
            rules.trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_settings_file_is_valid_and_has_the_found_commands() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for folder in ["web", "api", "notes"] {
            fs::create_dir_all(root.join(folder).join(".git")).unwrap();
        }
        fs::write(
            root.join("web/package.json"),
            r#"{"scripts":{"test":"node --test"}}"#,
        )
        .unwrap();
        fs::write(root.join("web/package-lock.json"), "{}").unwrap();
        fs::write(root.join("api/Cargo.toml"), "").unwrap();
        let (project, _) = Project::init(root).unwrap();
        let settings = project.settings().unwrap();
        assert_eq!(settings.folders(), ["api", "notes", "web"]);
        let web = settings.repository("web");
        assert_eq!(web.setup.as_deref(), Some("npm ci"));
        assert_eq!(web.check.as_deref(), Some("npm test"));
        assert_eq!(
            settings.repository("api").check.as_deref(),
            Some("cargo test")
        );
        assert_eq!(settings.repository("notes"), Repository::default());
        assert!(Project::init(root).is_err());
    }

    #[test]
    fn a_mistake_in_the_settings_is_an_error_with_its_name() {
        let error = |text: &str| format!("{:#}", Settings::parse(text).unwrap_err());
        assert!(error("agent: 2").contains("agent"));
        assert!(error("limit: 5").contains("30 or more"));
        assert!(Settings::parse("# nothing\n").is_ok());
        let new = Settings::parse(&settings_file(&[]).unwrap()).unwrap();
        assert_eq!(new.main_args, ["--reasoning-effort", "medium"]);
    }
}
