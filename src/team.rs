//! The files of a team: rules for everybody, and one file for each agent.
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The agent that the user talks with.
pub const MAIN: &str = "main";
/// The name of the human in messages.
pub const USER: &str = "user";

pub struct Team {
    pub root: PathBuf,
    pub dir: PathBuf,
}
/// One file in `.brigade/agents`. The text below its settings is for the agent.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agent {
    #[serde(skip)]
    pub name: String,
    /// One line for the list of agents.
    pub does: String,
    /// Where it works, from the folder that contains `.brigade`.
    pub folder: PathBuf,
    pub model: Option<String>,
    /// Give it a separate Git worktree, so that two agents do not overwrite each other's files.
    pub worktree: bool,
    /// More options for the Copilot CLI.
    pub args: Vec<String>,
    #[serde(skip)]
    pub text: String,
}
impl Agent {
    fn parse(name: &str, file: &str) -> Result<Self> {
        let rest = file.strip_prefix("---\n");
        let (settings, text) = rest
            .and_then(|r| r.split_once("\n---"))
            .context("start the file with settings between two lines of ---")?;
        // People write sentences here, and a colon in a sentence is not valid YAML.
        let sentence = |line: &str| {
            let plain = line.strip_prefix("does:").map(str::trim);
            let plain = plain.filter(|t| !t.starts_with(['"', '\'']));
            plain.map_or(line.to_owned(), |t| format!("does: {t:?}"))
        };
        let settings: Vec<_> = settings.lines().map(sentence).collect();
        let mut agent: Self = serde_yaml_ng::from_str(&settings.join("\n"))?;
        agent.name = name.into();
        agent.text = text.trim().into();
        Ok(agent)
    }
}

fn is_name(s: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    !s.is_empty() && s.len() <= 40 && s.bytes().all(plain) && s != USER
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

impl Team {
    pub fn at(root: PathBuf) -> Self {
        Self {
            dir: root.join(".brigade"),
            root,
        }
    }
    pub fn find() -> Result<Option<Self>> {
        // An agent can work in a checkout that contains another copy of these files.
        if let Some(root) = std::env::var_os("BRIGADE_ROOT") {
            return Ok(Some(Self::at(root.into())));
        }
        let here = std::env::current_dir()?.canonicalize()?;
        let mut folders = here.ancestors();
        let root = folders.find(|p| p.join(".brigade/TEAM.md").is_file());
        Ok(root.map(|r| Self::at(r.into())))
    }
    /// Create the files of a new team. Returns the names of its agents.
    pub fn init(root: &Path) -> Result<(Self, Vec<String>)> {
        let team = Self::at(root.canonicalize()?);
        ensure!(
            !team.dir.join("TEAM.md").exists(),
            "this folder already has a team; change the files in {}",
            team.dir.display()
        );
        let mut repos = Vec::new();
        repositories(&team.root, &team.root, 0, &mut repos)?;
        repos.sort();
        let agents = team.dir.join("agents");
        fs::create_dir_all(&agents)?;
        fs::write(
            team.dir.join(".gitignore"),
            "/run/\n/worktrees/\n/messages.jsonl\n",
        )?;
        let does = "Talks with the user, plans the work and leads the team";
        fs::write(
            agents.join("main.md"),
            format!(
                "---\ndoes: {does}\n---\n{}",
                include_str!("templates/main.md")
            ),
        )?;
        let mut names = vec![MAIN.to_owned()];
        for repo in repos {
            let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
            let path = repo.to_string_lossy().to_ascii_lowercase();
            let last = path.rsplit('/').next().unwrap_or_default();
            // Two repositories can have the same folder name.
            let short = !names.iter().any(|n| n == &format!("{last}-dev"));
            let id: String = if short { last } else { &path }
                .chars()
                .map(plain)
                .collect();
            let (id, folder) = if path.is_empty() {
                (String::new(), ".".to_owned())
            } else {
                (format!("{id}-"), repo.to_string_lossy().into_owned())
            };
            let place = if path.is_empty() {
                "this repository"
            } else {
                &folder
            };
            for (role, does, text) in [
                (
                    "dev",
                    "Builds and corrects code in",
                    include_str!("templates/dev.md"),
                ),
                (
                    "qa",
                    "Checks code changes in",
                    include_str!("templates/qa.md"),
                ),
            ] {
                let name = format!("{id}{role}");
                let folder = serde_json::to_string(&folder)?;
                fs::write(
                    agents.join(format!("{name}.md")),
                    format!(
                        "---\ndoes: {does} {place}\nfolder: {folder}\nworktree: true\n# model: <name>    Without this line, your Copilot settings decide.\n---\n{text}"
                    ),
                )?;
                names.push(name);
            }
        }
        // This file makes the folder a team, so it comes last.
        fs::write(team.dir.join("TEAM.md"), include_str!("templates/TEAM.md"))?;
        Ok((team, names))
    }
    /// The file of an agent. A copy such as `dev-2` uses the file of `dev`.
    fn file(&self, name: &str) -> Option<PathBuf> {
        let path = |n: &str| self.dir.join("agents").join(format!("{n}.md"));
        let copy = || {
            let (of, number) = name.rsplit_once('-')?;
            number.parse::<u32>().ok().filter(|_| of != MAIN)?;
            Some(path(of))
        };
        let own = Some(path(name)).filter(|p| p.is_file());
        own.or_else(copy).filter(|p| is_name(name) && p.is_file())
    }
    /// The agent whose file this agent uses: `dev` for its copy `dev-2`.
    pub fn original(&self, name: &str) -> String {
        let file = self.file(name);
        let stem = file.as_deref().and_then(Path::file_stem);
        stem.map_or(name.into(), |s| s.to_string_lossy().into_owned())
    }
    pub fn is_copy(&self, name: &str) -> bool {
        !self.dir.join("agents").join(format!("{name}.md")).is_file()
    }
    pub fn agent(&self, name: &str) -> Result<Agent> {
        let Some(file) = self.file(name) else {
            bail!(
                "no agent {name:?}; the agents are {}. To add one, write .brigade/agents/<name>.md",
                self.names()?.join(", ")
            );
        };
        let text = fs::read_to_string(&file)?;
        let short = file.file_name().unwrap_or_default().to_string_lossy();
        Agent::parse(name, &text).with_context(|| format!("agents/{short}"))
    }
    pub fn names(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for item in fs::read_dir(self.dir.join("agents"))? {
            let file = item?.path();
            if file.extension().is_some_and(|e| e == "md") {
                names.extend(file.file_stem().map(|n| n.to_string_lossy().into_owned()));
            }
        }
        // Copies have no file of their own. They exist after their first start.
        for item in fs::read_dir(self.dir.join("run")).into_iter().flatten() {
            let name = item?.file_name().to_string_lossy().into_owned();
            if !names.contains(&name) && self.file(&name).is_some() {
                names.push(name);
            }
        }
        names.sort_by_key(|n| (n != MAIN, n.clone()));
        Ok(names)
    }
    /// All agents and copies. The main agent comes first.
    pub fn agents(&self) -> Result<Vec<Agent>> {
        let agent = |name: &String| {
            // A mistake in one file must not stop the others.
            self.agent(name).unwrap_or_else(|e| Agent {
                name: name.clone(),
                does: format!("{e:#}"),
                ..Agent::default()
            })
        };
        Ok(self.names()?.iter().map(agent).collect())
    }
    pub fn run_dir(&self, agent: &str) -> PathBuf {
        self.dir.join("run").join(agent)
    }
    /// Everything that an agent must know. Copilot keeps this text for the whole session.
    pub fn instructions(&self, agent: &Agent, checkout: Option<&str>) -> Result<String> {
        let rules = fs::read_to_string(self.dir.join("TEAM.md"))?;
        let checkout = checkout.unwrap_or_default();
        let lead = if agent.name == MAIN {
            include_str!("templates/brigade.md")
        } else {
            ""
        };
        Ok(format!(
            "---\napplyTo: \"**\"\n---\n{}\n{lead}\n{}\n\n# Your own instructions\n\n{}\n",
            include_str!("templates/agent.md")
                .replace("{name}", &agent.name)
                .replace("{does}", &agent.does)
                .replace("{root}", &self.root.to_string_lossy())
                .replace("{checkout}", checkout),
            rules.trim(),
            agent.text
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_file_has_settings_and_text() {
        let file = "---\ndoes: Builds the app\nfolder: ios\nworktree: true\nargs: [--context, long_context]\n---\n\nUse SwiftUI.\n";
        let a = Agent::parse("ios-dev", file).unwrap();
        assert_eq!(
            (a.does.as_str(), a.text.as_str()),
            ("Builds the app", "Use SwiftUI.")
        );
        assert!(a.worktree && a.args.len() == 2 && a.model.is_none());
        let colon = Agent::parse("pm", "---\ndoes: Plans a ticket: goal and \"steps\"\n---\n");
        assert_eq!(colon.unwrap().does, "Plans a ticket: goal and \"steps\"");
        let quoted = Agent::parse("pm", "---\ndoes: 'Plans: all'\n---\n");
        assert_eq!(quoted.unwrap().does, "Plans: all");
        let wrong = Agent::parse("x", "---\nmodle: big\n---\n").unwrap_err();
        assert!(format!("{wrong:#}").contains("modle"), "{wrong:#}");
        assert!(Agent::parse("x", "Only text").is_err());
    }
}
