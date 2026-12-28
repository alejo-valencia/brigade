use crate::git;
use crate::selection::Policy;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct Workspace {
    pub root: PathBuf,
    pub dir: PathBuf,
}

impl Workspace {
    pub fn at(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("workspace {}", root.display()))?;
        Ok(Self {
            dir: root.join(".brigade"),
            root,
        })
    }
    pub fn find(start: &Path) -> Result<Self> {
        for root in start.canonicalize()?.ancestors() {
            if root.join(".brigade/workspace.yaml").is_file() {
                return Self::at(root);
            }
        }
        anyhow::bail!(
            "no Brigade workspace; run `brigade init` in the folder containing your repositories"
        )
    }
    pub fn load(&self) -> Result<Settings> {
        let s: Settings = serde_yaml_ng::from_slice(&fs::read(self.dir.join("workspace.yaml"))?)?;
        s.validate(self)?;
        Ok(s)
    }
    pub fn tree(&self, repo: &str, id: i64) -> PathBuf {
        self.dir
            .join("worktrees")
            .join(repo)
            .join(format!("t-{id}"))
    }
    pub fn run_dir(&self, id: i64) -> PathBuf {
        self.dir.join("run").join(format!("t-{id}"))
    }
    pub fn review_store(&self, id: i64) -> PathBuf {
        // Already ignored in both existing and new workspaces. Separate sealed
        // object data from the bridge's incoming uploads and live credentials.
        self.dir
            .join("worktrees/.snapshots")
            .join(format!("t-{id}"))
    }
    pub fn init(&self, s: &Settings) -> Result<()> {
        s.validate(self)?;
        fs::create_dir(&self.dir)
            .context(".brigade already exists or cannot be created; refusing to overwrite it")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        }
        git::git(&self.dir, &["init", "-b", "main"])?;
        fs::create_dir(self.dir.join("knowledge"))?;
        fs::write(
            self.dir.join(".gitignore"),
            "/state.db*\n/run/\n/worktrees/\n",
        )?;
        fs::write(
            self.dir.join("workspace.yaml"),
            serde_yaml_ng::to_string(s)?,
        )?;
        fs::write(self.dir.join("knowledge/README.md"), "# Workspace knowledge\n\nKeep reviewed project decisions here. Include the source and date.\n")?;
        git::config_commit(
            &self.dir,
            &[".gitignore", "workspace.yaml", "knowledge/README.md"],
            "Initialize Brigade workspace",
        )?;
        // If the workspace root is itself a repo, keep its nested config repo out of status.
        if self.root.join(".git").exists() {
            let exclude = git::git(
                &self.root,
                &[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-path",
                    "info/exclude",
                ],
            )?;
            let mut f = fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(exclude)?;
            writeln!(f, "\n/.brigade/")?;
        }
        Ok(())
    }
    pub fn save(&self, s: &Settings) -> Result<()> {
        s.validate(self)?;
        let text = serde_yaml_ng::to_string(s)?;
        if fs::read_to_string(self.dir.join("workspace.yaml"))? == text {
            return Ok(());
        }
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        temp.write_all(text.as_bytes())?;
        temp.persist(self.dir.join("workspace.yaml"))?;
        git::config_commit(
            &self.dir,
            &["workspace.yaml"],
            "Update Brigade workspace configuration",
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(try_from = "String", into = "String")]
pub enum Driver {
    Copilot,
    Demo,
    Custom(String),
}
impl Driver {
    pub fn id(&self) -> &str {
        match self {
            Self::Copilot => "copilot",
            Self::Demo => "demo",
            Self::Custom(s) => s,
        }
    }
}
impl From<Driver> for String {
    fn from(d: Driver) -> Self {
        d.id().to_owned()
    }
}
impl TryFrom<String> for Driver {
    type Error = String;
    fn try_from(s: String) -> std::result::Result<Self, Self::Error> {
        Ok(match s.as_str() {
            "copilot" => Self::Copilot,
            "claude" => return Err("Claude Code is not supported yet; use copilot".into()),
            "demo" => Self::Demo,
            _ if label(&s) => Self::Custom(s),
            _ => return Err("invalid harness ID".into()),
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Master,
    Pm,
    Developer,
    Qa,
    /// Judges changes like QA, for the paths that its agent names.
    Security,
}
impl Role {
    /// Judges submissions and records verdicts.
    pub fn reviews(&self) -> bool {
        matches!(self, Self::Qa | Self::Security)
    }
    pub fn plans(&self) -> bool {
        matches!(self, Self::Master | Self::Pm)
    }
    pub fn name(&self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::Pm => "pm",
            Self::Developer => "developer",
            Self::Qa => "qa",
            Self::Security => "security",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::Master,
            Self::Pm,
            Self::Developer,
            Self::Qa,
            Self::Security,
        ]
        .into_iter()
        .find(|r| r.name() == s)
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    Fast,
    Balanced,
    Deep,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repo {
    pub path: PathBuf,
    pub branch: String,
    pub gate: Vec<String>,
    #[serde(default)]
    pub qa: QaPolicy,
}
/// When independent QA judges a change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QaPolicy {
    /// Every QA agent of the repository must pass the exact commit before it can merge.
    #[default]
    BeforeMerge,
    /// QA is planned separately and `release-check` reads its verdicts.
    AfterMerge,
    Off,
}
/// Which ready tasks Brigade starts by itself. The operator always approves merges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Autostart {
    #[default]
    Off,
    /// Run the tests of each submission, then its QA, then corrections of rejected work.
    QaAndFixes,
    All,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub team: String,
    pub role: Role,
    pub repo: Option<String>,
    pub driver: Driver,
    pub contacts: Vec<String>,
    /// For a reviewer: judge only changes that touch these paths. Empty means every change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Name of a file in `.brigade/roles`. The default is the name of the role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}
/// Which merges start a plan in another repository. Empty lists mean no condition.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MergeCondition {
    /// At least one changed file is in one of these paths.
    pub paths: Vec<String>,
    /// Changes that touch only these paths do not count.
    pub ignore: Vec<String>,
}
impl MergeCondition {
    pub fn accepts(&self, files: &[String]) -> bool {
        let inside = |scopes: &[String], file: &str| scopes.iter().any(|s| git::in_scope(s, file));
        let mut counted = files.iter().filter(|f| !inside(&self.ignore, f));
        if self.paths.is_empty() {
            counted.next().is_some()
        } else {
            counted.any(|f| inside(&self.paths, f))
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub model: String,
    pub effort: Option<String>,
    pub context: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Harness {
    pub program: String,
    pub args: Vec<String>,
}
/// Tool rules for Copilot, such as `shell(npm test:*)`. Keys in the settings are roles or agent IDs.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    /// Replaces the built-in list of tools that run without a question.
    pub allow: Option<Vec<String>>,
    /// Adds to the built-in list of blocked tools.
    #[serde(default)]
    pub deny: Vec<String>,
    /// More folders that this agent may use, such as an SDK. `~/` is allowed.
    #[serde(default)]
    pub paths: Vec<PathBuf>,
    /// Run shell commands in the macOS sandbox. This is the default for developers and QA.
    pub sandbox: Option<bool>,
}
/// AI credit limits. Brigade stops a run at its limit and starts no work above the others.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub run_aic: Option<f64>,
    pub goal_aic: Option<f64>,
    pub day_aic: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrigger {
    pub repo: String,
    pub planner: String,
    #[serde(default)]
    pub when: MergeCondition,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub version: u32,
    pub repos: BTreeMap<String, Repo>,
    pub agents: BTreeMap<String, Agent>,
    /// Keys are driver names, then fast/balanced/deep. Values are harness-native.
    pub routing: BTreeMap<String, BTreeMap<String, Route>>,
    #[serde(default)]
    pub model_selection: BTreeMap<String, Policy>,
    #[serde(default)]
    pub harnesses: BTreeMap<String, Harness>,
    #[serde(default)]
    pub on_merge: BTreeMap<String, MergeTrigger>,
    #[serde(default)]
    pub permissions: BTreeMap<String, Permissions>,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub autostart: Autostart,
    /// Roles whose proposed knowledge is accepted without the operator.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub knowledge_editors: Vec<Role>,
    pub max_runs: usize,
    pub max_minutes: u32,
    pub doc_paths: Vec<PathBuf>,
}

pub fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn skip(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target" | "vendor" | "build")
}

fn scan(root: &Path, path: &Path, depth: usize, repos: &mut BTreeMap<String, Repo>) -> Result<()> {
    if path.join(".git").exists() {
        let name = path
            .file_name()
            .and_then(|x| x.to_str())
            .context("repository name must be UTF-8")?;
        let name: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        ensure!(
            !repos.contains_key(&name),
            "duplicate repository name {name}; initialize a narrower folder"
        );
        let relative = path.strip_prefix(root)?;
        let branch =
            git::branch(path).with_context(|| format!("discover repository {}", path.display()))?;
        repos.insert(
            name,
            Repo {
                path: if relative.as_os_str().is_empty() {
                    ".".into()
                } else {
                    relative.into()
                },
                branch,
                gate: vec![],
                qa: QaPolicy::default(),
            },
        );
        return Ok(());
    }
    if depth < 4 {
        for item in fs::read_dir(path)? {
            let item = item?;
            if item.file_type()?.is_dir() && !skip(&item.file_name().to_string_lossy()) {
                scan(root, &item.path(), depth + 1, repos)?;
            }
        }
    }
    Ok(())
}

impl Settings {
    pub fn propose(ws: &Workspace, driver: Driver) -> Result<Self> {
        let mut repos = BTreeMap::new();
        scan(&ws.root, &ws.root, 0, &mut repos)?;
        ensure!(
            !repos.is_empty(),
            "no git repositories found (search depth: four); clone or initialize one first"
        );
        let mut agents = BTreeMap::new();
        for repo in repos.keys() {
            for (suffix, role) in [("dev", Role::Developer), ("qa", Role::Qa), ("pm", Role::Pm)] {
                let mut contacts = vec!["master".into()];
                contacts.extend(
                    ["dev", "qa", "pm"]
                        .into_iter()
                        .filter(|s| *s != suffix)
                        .map(|s| format!("{repo}-{s}")),
                );
                agents.insert(
                    format!("{repo}-{suffix}"),
                    Agent {
                        team: repo.clone(),
                        role,
                        repo: Some(repo.clone()),
                        driver: driver.clone(),
                        contacts,
                        paths: vec![],
                        instructions: None,
                    },
                );
            }
        }
        agents.insert(
            "master".into(),
            Agent {
                team: "workspace".into(),
                role: Role::Master,
                repo: None,
                driver,
                contacts: agents.keys().cloned().collect(),
                paths: vec![],
                instructions: None,
            },
        );
        let mut routing = BTreeMap::new();
        for name in ["demo", "copilot"] {
            let mut profiles = BTreeMap::new();
            for p in ["fast", "balanced", "deep"] {
                profiles.insert(
                    p.into(),
                    Route {
                        model: if name == "demo" { "fixture" } else { "auto" }.into(),
                        effort: None,
                        context: (name == "copilot").then(|| {
                            if p == "deep" {
                                "long_context".into()
                            } else {
                                "default".into()
                            }
                        }),
                    },
                );
            }
            routing.insert(name.into(), profiles);
        }
        let mut doc_paths = vec![];
        for entry in fs::read_dir(&ws.root)? {
            let e = entry?;
            let t = e.file_type()?;
            if (t.is_dir() && e.file_name() == "docs")
                || (t.is_file() && e.path().extension().is_some_and(|x| x == "md"))
            {
                doc_paths.push(PathBuf::from(e.file_name()));
            }
        }
        doc_paths.sort();
        Ok(Self {
            version: 1,
            repos,
            agents,
            routing,
            model_selection: BTreeMap::new(),
            harnesses: BTreeMap::new(),
            on_merge: BTreeMap::new(),
            permissions: BTreeMap::new(),
            limits: Limits {
                run_aic: Some(100.0),
                goal_aic: Some(500.0),
                day_aic: Some(2000.0),
            },
            autostart: Autostart::QaAndFixes,
            knowledge_editors: vec![],
            max_runs: 4,
            max_minutes: 30,
            doc_paths,
        })
    }
    pub fn route(&self, driver: &Driver, profile: &Profile) -> Result<&Route> {
        let d = driver.id();
        let p = match profile {
            Profile::Fast => "fast",
            Profile::Balanced => "balanced",
            Profile::Deep => "deep",
        };
        self.routing
            .get(d)
            .and_then(|r| r.get(p))
            .with_context(|| format!("no route for {d}/{p}"))
    }
    /// Agents that must judge a change of these files. Without files: agents that judge every
    /// change in the repository.
    pub fn reviewers(&self, repo: &str, files: &[String]) -> BTreeSet<&str> {
        self.agents
            .iter()
            .filter(|(_, a)| a.role.reviews() && a.repo.as_deref() == Some(repo))
            .filter(|(_, a)| {
                a.paths.is_empty()
                    || files
                        .iter()
                        .any(|f| a.paths.iter().any(|scope| git::in_scope(scope, f)))
            })
            .map(|(id, _)| id.as_str())
            .collect()
    }
    /// Profiles of one driver that a catalog controls, and those pinned to a named model.
    pub fn selection_scope(&self, driver: &str) -> (Vec<&str>, BTreeMap<&str, &str>) {
        let routes = self.routing.get(driver).into_iter().flatten();
        let (auto, pinned): (Vec<_>, Vec<_>) = routes.partition(|(_, r)| r.model == "auto");
        (
            auto.into_iter().map(|(p, _)| p.as_str()).collect(),
            pinned
                .into_iter()
                .map(|(p, r)| (p.as_str(), r.model.as_str()))
                .collect(),
        )
    }
    pub fn effective_route(&self, driver: &Driver, profile: &Profile) -> Result<Route> {
        let mut route = self.route(driver, profile)?.clone();
        // Older workspaces specify effort even for Copilot's automatic selection.
        if *driver == Driver::Copilot && route.model == "auto" {
            route.effort = None;
        }
        Ok(route)
    }
    pub fn validate(&self, ws: &Workspace) -> Result<()> {
        ensure!(
            self.version == 1
                && (1..=32).contains(&self.max_runs)
                && (1..=1440).contains(&self.max_minutes),
            "invalid version or run limits"
        );
        let limits = [
            self.limits.run_aic,
            self.limits.goal_aic,
            self.limits.day_aic,
        ];
        ensure!(
            limits
                .into_iter()
                .flatten()
                .all(|n| n.is_finite() && n > 0.0),
            "credit limits must be more than 0"
        );
        for (who, p) in &self.permissions {
            ensure!(
                Role::parse(who).is_some() || self.agents.contains_key(who),
                "permissions name {who:?}, which is not a role or an agent"
            );
            ensure!(
                p.allow
                    .iter()
                    .flatten()
                    .chain(&p.deny)
                    .all(|r| !r.is_empty() && !r.starts_with('-') && !r.contains(['\n', '\0'])),
                "invalid tool rule for {who}"
            );
            ensure!(
                p.paths
                    .iter()
                    .all(|p| p.is_absolute() || p.starts_with("~")),
                "folders for {who} must be absolute or start with ~/"
            );
        }
        ensure!(!self.repos.is_empty(), "no repositories configured");
        for (id, repo) in &self.repos {
            ensure!(label(id), "invalid repository id {id:?}");
            ensure!(
                repo.path
                    .components()
                    .all(|p| matches!(p, Component::Normal(_) | Component::CurDir)),
                "repository path must be relative"
            );
            let path = ws.root.join(&repo.path).canonicalize()?;
            ensure!(
                path.starts_with(&ws.root)
                    && !path.starts_with(&ws.dir)
                    && path.join(".git").exists(),
                "not a workspace repository: {id}"
            );
            git::git(&path, &["check-ref-format", "--branch", &repo.branch])?;
            ensure!(
                repo.gate.first().is_none_or(|s| !s.is_empty()),
                "empty gate executable"
            );
        }
        ensure!(
            self.agents
                .get("master")
                .is_some_and(|a| a.role == Role::Master),
            "master role required"
        );
        for (id, t) in &self.on_merge {
            ensure!(
                label(id)
                    && self.repos.contains_key(&t.repo)
                    && self
                        .agents
                        .get(&t.planner)
                        .is_some_and(|a| a.role == Role::Pm && a.repo.as_deref() != Some(&t.repo)),
                "invalid cross-repository merge trigger {id}"
            );
            let scopes = t.when.paths.iter().chain(&t.when.ignore);
            ensure!(
                scopes.into_iter().all(|p| git::valid_scope(p)),
                "conditions of merge trigger {id} must be repository-relative files or folders"
            );
        }
        for (name, h) in &self.harnesses {
            ensure!(
                label(name)
                    && !matches!(name.as_str(), "copilot" | "claude" | "demo")
                    && !h.program.trim().is_empty(),
                "invalid custom harness {name}"
            );
        }
        for (name, policy) in &self.model_selection {
            ensure!(name == "copilot"
                || self.harnesses.get(name).is_some_and(|h| h.args.iter().any(|a| a=="{model}")),
                "model selection needs Copilot or a custom harness with a {{model}} argument: {name}");
            policy
                .validate()
                .with_context(|| format!("model selection for {name}"))?;
            for agent in policy.workload_estimates.keys() {
                ensure!(
                    self.agents
                        .get(agent)
                        .is_some_and(|a| a.driver.id() == name),
                    "workload estimate names {agent:?}, which is not a {name} agent"
                );
            }
        }
        for (id, a) in &self.agents {
            ensure!(label(id) && label(&a.team), "invalid agent/team name: {id}");
            ensure!(
                (id == "master" && a.role == Role::Master && a.repo.is_none())
                    || (id != "master"
                        && a.role != Role::Master
                        && a.repo.as_ref().is_some_and(|r| self.repos.contains_key(r))),
                "invalid role or repository for {id}"
            );
            ensure!(
                a.contacts.iter().all(|s| self.agents.contains_key(s)),
                "unknown contact for {id}"
            );
            ensure!(
                a.paths.is_empty() || a.role.reviews(),
                "{id} has `paths`, but only QA and security agents use them"
            );
            ensure!(
                a.paths.iter().all(|p| git::valid_scope(p)),
                "`paths` of {id} must be repository-relative files or folders"
            );
            if let Some(name) = &a.instructions {
                ensure!(
                    ws.instructions(name)?.is_some(),
                    "{id} needs .brigade/roles/{name}.md; add it with `brigade role set {name} <file>`"
                );
            }
            if let Driver::Custom(name) = &a.driver {
                ensure!(
                    self.harnesses.contains_key(name),
                    "missing custom harness {name}"
                );
            }
            for p in [Profile::Fast, Profile::Balanced, Profile::Deep] {
                let route = self.route(&a.driver, &p)?;
                ensure!(
                    !route.model.is_empty() && !route.model.starts_with('-'),
                    "invalid model for {id}"
                );
                if let Some(e) = &route.effort {
                    ensure!(
                        matches!(e.as_str(), "low" | "medium" | "high" | "xhigh" | "max"),
                        "invalid effort"
                    );
                }
                if let Some(c) = &route.context {
                    ensure!(
                        (a.driver == Driver::Copilot || matches!(a.driver, Driver::Custom(_)))
                            && matches!(c.as_str(), "default" | "long_context"),
                        "unsupported context setting"
                    );
                }
            }
        }
        for p in &self.doc_paths {
            ensure!(!p.as_os_str().is_empty() && p.components().all(|c|matches!(c,Component::Normal(s) if !s.to_string_lossy().starts_with('.'))), "invalid doc path: {}",p.display());
            ensure!(
                ws.root.join(p).canonicalize()?.starts_with(&ws.root),
                "document outside workspace"
            );
        }
        Ok(())
    }
}
