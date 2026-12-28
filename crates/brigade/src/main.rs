mod demo;
mod doctor;
mod ui;
use anyhow::{bail, ensure, Context, Result};
use brigade_core::config::{
    Driver, MergeCondition, MergeTrigger, Profile, Role, Settings, Workspace,
};
use brigade_core::selection::Policy;
use brigade_core::store::Feedback;
use brigade_core::team::{Member, TeamChange};
use brigade_runtime::{
    daemon, hook,
    ipc::{self, Request},
    mcp,
};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Parser)]
#[command(
    version,
    about = "Coordinate coding agents across local Git repositories"
)]
struct Cli {
    /// Workspace parent folder (also discovered from the current directory).
    #[arg(long, short = 'w', global = true)]
    workspace: Option<PathBuf>,
    /// Emit machine-readable results.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Discover repositories and approve the workspace plan.
    Init {
        #[arg(long, value_enum)]
        driver: Option<Native>,
        /// Select named models from this operator-approved YAML catalog for the primary driver.
        #[arg(long)]
        model_catalog: Option<PathBuf>,
        #[arg(long)]
        yes: bool,
    },
    /// Create a new two-repository offline demo; never reuse an existing directory.
    Demo { path: PathBuf },
    /// Check this computer and workspace before work starts. Uses no credits.
    Doctor,
    /// Start the workspace host and wait until it is ready.
    Up,
    /// Run the workspace host in the foreground.
    Serve,
    /// Stop an idle workspace host.
    Down,
    /// Show the live team and task board.
    Ui,
    /// List agents and task states.
    Status,
    /// Give the master agent a planning goal.
    Ask { goal: String },
    /// Queue a task. Starting an agent is a separate operator action.
    Add {
        agent: String,
        title: String,
        #[arg(long, default_value = ".")]
        scope: String,
        #[arg(long, value_enum)]
        profile: Option<Tier>,
        /// Start only after this task is merged or finished. Repeat for more tasks.
        #[arg(long, value_name = "TASK")]
        after: Vec<i64>,
        /// For a QA agent: the developer task to check.
        #[arg(long, value_name = "TASK")]
        verifies: Option<i64>,
    },
    /// Start an approved task in a new PTY.
    Start { task: i64 },
    /// Take over a live terminal by task ID or agent name; Ctrl+] detaches.
    Attach {
        agent: String,
        /// Send one line under the same exclusive keyboard lease and detach.
        #[arg(long)]
        line: Option<String>,
    },
    /// Revoke a task and stop its managed processes. Keep its worktree.
    Cancel {
        task: i64,
        #[arg(long)]
        reason: String,
    },
    /// Inspect a submitted commit and its exact test command. Issue a one-use review ID.
    Review {
        task: i64,
        /// Show the escaped patch from the verified object snapshot.
        #[arg(long)]
        diff: bool,
    },
    /// Approve the exact commit and gate shown by `brigade review`.
    Merge {
        task: i64,
        #[arg(long)]
        commit: String,
        #[arg(long, help = "ID from `brigade review <task>`")]
        review: String,
    },
    /// Ask QA to check submitted work again. Reopens rejected work.
    Retest { task: i64 },
    /// Start a failed task again. A developer continues in the same checkout.
    Retry { task: i64 },
    /// Build a change that takes a merged task back. It needs tests, QA and approval like any other.
    Undo { task: i64 },
    /// Replay submitted work on the current head of its branch. Automatic work does this itself.
    Update { task: i64 },
    /// Stop automatic tests, QA and corrections. Running sessions continue.
    Pause,
    /// Continue automatic tests, QA and corrections.
    Resume,
    /// Read the audit trail for one task.
    Events { task: i64 },
    /// Check that all required QA agents passed the exact published branch head. Does not deploy.
    ReleaseCheck {
        repo: String,
        #[arg(long)]
        commit: String,
    },
    /// Preview the model comparison without starting a task, or inspect its recorded launch decision.
    Route { task: i64 },
    /// Record the operator's quality assessment of a finished model run.
    Feedback {
        task: i64,
        #[arg(value_enum)]
        outcome: Outcome,
    },
    /// Inspect or change workspace configuration (no hand-editing required).
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Let the master suggest a team, and accept a suggestion.
    Team {
        #[command(subcommand)]
        cmd: TeamCmd,
    },
    /// Add, change or remove one agent.
    Agent {
        #[command(subcommand)]
        cmd: AgentCmd,
    },
    /// Read or write the instructions and required steps of a role or an agent.
    Role {
        #[command(subcommand)]
        cmd: RoleCmd,
    },
    /// Connect repositories: a merge in one starts a plan in another.
    Rule {
        #[command(subcommand)]
        cmd: RuleCmd,
    },
    /// Search reviewed facts, inspect proposals or accept one into the workspace Git repo.
    Knowledge {
        #[command(subcommand)]
        cmd: KnowledgeCmd,
    },
    /// Refresh the index of approved Markdown paths.
    Reindex,
    #[command(hide = true)]
    Mcp,
    /// Answer one event of a managed Copilot run.
    #[command(hide = true)]
    Hook { event: String },
    #[command(hide = true)]
    DemoAgent { config: PathBuf },
    #[cfg(windows)]
    #[command(hide = true)]
    ManagedChild {
        permit: PathBuf,
        #[arg(last=true,required=true,num_args=1..)]
        args: Vec<std::ffi::OsString>,
    },
}
#[derive(Clone, ValueEnum)]
enum Native {
    Copilot,
    Demo,
}
#[derive(Clone, ValueEnum)]
enum Tier {
    Fast,
    Balanced,
    Deep,
}
#[derive(Clone, ValueEnum)]
enum Outcome {
    Pass,
    Fail,
    /// The run says nothing about the model, for example an expired login.
    Ignore,
}
impl From<Tier> for Profile {
    fn from(v: Tier) -> Self {
        match v {
            Tier::Fast => Self::Fast,
            Tier::Balanced => Self::Balanced,
            Tier::Deep => Self::Deep,
        }
    }
}
#[derive(Subcommand)]
enum ConfigCmd {
    Show,
    /// Replace one driver's approved model catalog. Use "-" for stdin. Named profile pins are preserved.
    Catalog {
        driver: String,
        file: PathBuf,
    },
    /// Set a JSON pointer to a YAML value, e.g. /max_runs 3.
    Set {
        pointer: String,
        value: String,
    },
    /// Replace the full configuration with validated YAML. Use "-" for stdin.
    Apply {
        file: PathBuf,
    },
    /// Configure the test executable and its arguments for a repository.
    Gate {
        repo: String,
        #[arg(last=true,required=true,num_args=1..)]
        command: Vec<String>,
    },
}
#[derive(Subcommand)]
enum TeamCmd {
    /// Start the master to look at the repositories and suggest a team. Uses credits.
    Suggest {
        /// What the team must be good at.
        #[arg(default_value = "")]
        wish: String,
    },
    /// Show the open suggestions.
    Show,
    Accept {
        id: i64,
    },
}
#[derive(Clone, ValueEnum)]
enum MemberRole {
    Pm,
    Developer,
    Qa,
    Security,
}
#[derive(Subcommand)]
enum AgentCmd {
    /// Add an agent, or replace its settings.
    Set {
        id: String,
        #[arg(long, value_enum)]
        role: MemberRole,
        #[arg(long)]
        repo: String,
        #[arg(long)]
        team: Option<String>,
        /// Reviewers only: judge only changes in this file or folder. Repeat for more.
        #[arg(long = "path", value_name = "PATH")]
        paths: Vec<String>,
        /// Another agent to talk to, besides the master and the own team. Repeat for more.
        #[arg(long = "contact", value_name = "AGENT")]
        contacts: Vec<String>,
        /// Name of an instruction file; see `brigade role`.
        #[arg(long)]
        instructions: Option<String>,
    },
    Remove {
        id: String,
    },
}
#[derive(Subcommand)]
enum RoleCmd {
    /// Print the instructions and required steps.
    Show { name: String },
    /// Save instructions from a Markdown file. Use "-" for stdin. List items below "Before you
    /// start" and "Before you submit" become required steps.
    Set { name: String, file: PathBuf },
}
#[derive(Subcommand)]
enum RuleCmd {
    /// After a merge in one repository, start a PM of another repository.
    Set {
        id: String,
        #[arg(long)]
        repo: String,
        #[arg(long)]
        planner: String,
        /// Only for changes in this file or folder. Repeat for more.
        #[arg(long = "path", value_name = "PATH")]
        paths: Vec<String>,
        /// Not for changes that touch only this file or folder. Repeat for more.
        #[arg(long = "ignore", value_name = "PATH")]
        ignore: Vec<String>,
    },
    Remove {
        id: String,
    },
}
/// The goal of `brigade team suggest`.
const TEAM_GOAL: &str = "Suggest the team for this workspace. Look at the files of every repository and at the shared documents. Then call team_propose one time.\n\nThink about: which repositories need the same feature, and a rule that starts the PM of the second one after a merge in the first; which folders handle sign-in, money, private data or the network, and a security agent for those paths; which required steps prevent expensive mistakes, such as reading an interface document before a change. Write short instructions with the real commands and file names of each repository. Keep the team small: every reviewer costs credits on every change it judges. Do not create tasks. Finish with task_submit.";
#[derive(Subcommand)]
enum KnowledgeCmd {
    Search { query: String },
    Proposals,
    Accept { id: String },
}
fn main() {
    if let Err(e) = execute() {
        eprintln!("brigade: {e:#}");
        std::process::exit(1)
    }
}

fn prompt(question: &str) -> Result<String> {
    eprint!("{question} ");
    io::stderr().flush()?;
    let mut text = String::new();
    ensure!(
        io::stdin().read_line(&mut text)? > 0,
        "setup canceled at end of input"
    );
    Ok(text.trim().into())
}
/// Text of a file, or of standard input for "-".
fn read_input(file: &Path) -> Result<String> {
    if file == Path::new("-") {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        return Ok(text);
    }
    fs::read_to_string(file).with_context(|| format!("read {}", file.display()))
}
fn read_catalog(file: &Path) -> Result<Policy> {
    let input = read_input(file)?;
    let policy: Policy = serde_yaml_ng::from_str(&input).context("parse model catalog")?;
    policy.validate()?;
    Ok(policy)
}
fn setup(
    ws: &Workspace,
    chosen: Option<&Native>,
    catalog: Option<&Path>,
    yes: bool,
) -> Result<Settings> {
    if !yes {
        ensure!(
            io::stdin().is_terminal(),
            "interactive approval required; use --yes for scripted setup"
        );
    }
    let driver = match chosen {
        Some(Native::Copilot) => Driver::Copilot,
        Some(Native::Demo) => Driver::Demo,
        None => {
            let answer = if yes {
                String::new()
            } else {
                prompt("Primary harness: copilot, or demo for offline agents [copilot]?")?
            };
            match answer.as_str() {
                "" | "copilot" => Driver::Copilot,
                "demo" => Driver::Demo,
                _ => bail!("unknown harness"),
            }
        }
    };
    let mut s = Settings::propose(ws, driver.clone())?;
    if let Some(file) = catalog {
        ensure!(driver != Driver::Demo, "demo does not launch a model");
        ensure!(
            yes || file != Path::new("-"),
            "use a catalog file for interactive setup"
        );
        let policy = read_catalog(file)?;
        eprintln!(
            "Adaptive model selection for {}: {:?}",
            driver.id(),
            policy.models.keys().collect::<Vec<_>>()
        );
        s.model_selection.insert(driver.id().into(), policy);
        for route in s
            .routing
            .get_mut(driver.id())
            .context("missing primary driver routes")?
            .values_mut()
        {
            route.model = "auto".into();
        }
    }
    eprintln!(
        "Workspace: {}\nRepositories: {}",
        ws.root.display(),
        s.repos.keys().cloned().collect::<Vec<_>>().join(", ")
    );
    if !yes {
        let list = prompt("Use all repositories [Enter], or enter IDs separated by commas:")?;
        if !list.is_empty() {
            let selected: BTreeSet<_> = list.split(',').map(str::trim).collect();
            ensure!(
                selected.iter().all(|k| s.repos.contains_key(*k)),
                "selection contains an unknown repository"
            );
            s.repos.retain(|k, _| selected.contains(k.as_str()));
            s.agents
                .retain(|_, a| a.repo.as_ref().is_none_or(|r| s.repos.contains_key(r)));
            let names: BTreeSet<_> = s.agents.keys().cloned().collect();
            for a in s.agents.values_mut() {
                a.contacts.retain(|c| names.contains(c));
            }
            s.on_merge
                .retain(|_, r| s.repos.contains_key(&r.repo) && s.agents.contains_key(&r.planner));
        }
        if !s.doc_paths.is_empty() {
            eprintln!("Shared Markdown sources: {:?}", s.doc_paths);
            match prompt("Include these sources in agent search? [y/N]")?
                .to_ascii_lowercase()
                .as_str()
            {
                "y" | "yes" => {}
                _ => s.doc_paths.clear(),
            }
        }
    }
    eprintln!(
        "Before a merge: tests, then a QA pass, then your approval. Automatic work: {}.",
        serde_json::to_value(s.autostart)?
            .as_str()
            .unwrap_or_default()
    );
    eprintln!("Harness: {}\nAgents: {}\nMerge triggers: {:?}\nDocument paths: {:?}\nNo agent starts during setup.",
        driver.id(),s.agents.keys().cloned().collect::<Vec<_>>().join(", "),s.on_merge.keys().collect::<Vec<_>>(),s.doc_paths);
    if !yes
        && !matches!(
            prompt("Create .brigade with this plan? [y/N]")?
                .to_ascii_lowercase()
                .as_str(),
            "y" | "yes"
        )
    {
        bail!("not approved; no changes made")
    }
    Ok(s)
}

fn execute() -> Result<()> {
    let cli = Cli::parse();
    ensure!(
        cfg!(target_os = "macos"),
        "Brigade supports macOS only in this version"
    );
    let cwd = match &cli.workspace {
        Some(p) => p.clone(),
        None => std::env::current_dir()?,
    };
    match &cli.action {
        Action::Init {
            driver,
            model_catalog,
            yes,
        } => {
            let ws = Workspace::at(&cwd)?;
            ensure!(
                !ws.dir.exists(),
                ".brigade already exists; not overwriting it"
            );
            let cfg = setup(&ws, driver.as_ref(), model_catalog.as_deref(), *yes)?;
            ws.init(&cfg)?;
            return output(
                serde_json::json!({"initialized":ws.dir,"next":"brigade ui"}),
                cli.json,
            );
        }
        Action::Demo { path } => return demo::create(&cwd.join(path)),
        Action::Doctor => return doctor::run(&cwd, cli.json),
        Action::Mcp => return mcp::bridge(&ipc::workspace_from_env()?),
        Action::Hook { event } => return hook::run(&ipc::workspace_from_env()?, event),
        Action::DemoAgent { config } => return demo::agent(config),
        #[cfg(windows)]
        Action::ManagedChild { permit, args } => {
            let until = Instant::now() + Duration::from_secs(10);
            while !permit.is_file() {
                ensure!(Instant::now() < until, "process job assignment timed out");
                thread::sleep(Duration::from_millis(10));
            }
            let (program, rest) = args.split_first().context("missing managed executable")?;
            let status = Command::new(program)
                .args(rest)
                .status()
                .context("start managed executable")?;
            std::process::exit(status.code().unwrap_or(1));
        }
        _ => {}
    }
    let ws = if cli.workspace.is_some() {
        Workspace::find(&cwd)?
    } else {
        ipc::workspace_from_env()?
    };
    let req = match cli.action {
        Action::Serve => return daemon::serve(ws),
        Action::Up => return up(&ws),
        Action::Ui => {
            up(&ws)?;
            return ui::board(&ws);
        }
        Action::Down => Request::Down,
        Action::Status => {
            let v = ipc::call(&ws, Request::Status)?;
            if cli.json {
                return output(v, true);
            }
            return ui::print_status(v);
        }
        Action::Ask { goal } => Request::Ask { goal },
        Action::Start { task } => Request::Start { task },
        Action::Add {
            agent,
            title,
            scope,
            profile,
            after,
            verifies,
        } => Request::Add {
            agent,
            title,
            scope,
            profile: profile.map(Into::into),
            after,
            verifies,
        },
        Action::Retest { task } => Request::Retest { task },
        Action::Retry { task } => Request::Retry { task },
        Action::Undo { task } => Request::Undo { task },
        Action::Update { task } => Request::Move { task },
        Action::Pause => Request::Pause { paused: true },
        Action::Resume => Request::Pause { paused: false },
        Action::Attach { agent, line } => {
            let id = ui::resolve_live(&ws, &agent)?;
            return if let Some(text) = line {
                ui::one_line(&ws, id, &text)
            } else {
                ui::attached(&ws, id)
            };
        }
        Action::Cancel { task, reason } => Request::Cancel { task, reason },
        Action::Review { task, diff } => {
            let mut v = ipc::call(&ws, Request::Review { task, diff })?;
            if diff && !cli.json {
                let patch = v
                    .as_object_mut()
                    .and_then(|o| o.remove("diff"))
                    .context("missing reviewed diff")?;
                output(v, false)?;
                println!("\n{}", patch.as_str().context("invalid reviewed diff")?);
                return Ok(());
            }
            return output(v, cli.json);
        }
        Action::Merge {
            task,
            commit,
            review,
        } => Request::Merge {
            task,
            commit,
            review,
        },
        Action::Events { task } => Request::Events { task },
        Action::ReleaseCheck { repo, commit } => Request::ReleaseCheck { repo, commit },
        Action::Route { task } => Request::Route { task },
        Action::Feedback { task, outcome } => Request::Feedback {
            task,
            outcome: match outcome {
                Outcome::Pass => Feedback::Pass,
                Outcome::Fail => Feedback::Fail,
                Outcome::Ignore => Feedback::Ignore,
            },
        },
        Action::Reindex => Request::Reindex,
        Action::Team { cmd } => match cmd {
            TeamCmd::Suggest { wish } if wish.is_empty() => Request::Ask {
                goal: TEAM_GOAL.into(),
            },
            TeamCmd::Suggest { wish } => Request::Ask {
                goal: format!("{TEAM_GOAL}\n\nThe operator's wish: {wish}"),
            },
            TeamCmd::Show => Request::TeamProposals,
            TeamCmd::Accept { id } => Request::TeamAccept { id },
        },
        Action::Agent { cmd } => {
            let mut change = TeamChange::default();
            match cmd {
                AgentCmd::Set {
                    id,
                    role,
                    repo,
                    team,
                    paths,
                    contacts,
                    instructions,
                } => {
                    let role = match role {
                        MemberRole::Pm => Role::Pm,
                        MemberRole::Developer => Role::Developer,
                        MemberRole::Qa => Role::Qa,
                        MemberRole::Security => Role::Security,
                    };
                    let member = Member {
                        role,
                        repo,
                        team,
                        paths,
                        contacts,
                        instructions,
                    };
                    change.agents.insert(id, member);
                }
                AgentCmd::Remove { id } => change.remove.push(id),
            }
            Request::TeamChange { change }
        }
        Action::Rule { cmd } => {
            let mut change = TeamChange::default();
            match cmd {
                RuleCmd::Set {
                    id,
                    repo,
                    planner,
                    paths,
                    ignore,
                } => {
                    let when = MergeCondition { paths, ignore };
                    change.rules.insert(
                        id,
                        MergeTrigger {
                            repo,
                            planner,
                            when,
                        },
                    );
                }
                RuleCmd::Remove { id } => change.remove_rules.push(id),
            }
            Request::TeamChange { change }
        }
        Action::Role { cmd } => match cmd {
            RoleCmd::Show { name } => {
                let v = ipc::call(&ws, Request::Instructions { name, text: None })?;
                if cli.json {
                    return output(v, true);
                }
                println!("{}", v["text"].as_str().unwrap_or_default());
                return Ok(());
            }
            RoleCmd::Set { name, file } => Request::Instructions {
                name,
                text: Some(read_input(&file)?),
            },
        },
        Action::Knowledge { cmd } => match cmd {
            KnowledgeCmd::Search { query } => Request::Knowledge { query },
            KnowledgeCmd::Proposals => Request::Proposals,
            KnowledgeCmd::Accept { id } => Request::Accept { id },
        },
        Action::Config { cmd } => match cmd {
            ConfigCmd::Catalog { driver, file } => Request::ModelCatalog {
                driver,
                policy: read_catalog(&file)?,
            },
            ConfigCmd::Show => {
                let v = ipc::call(&ws, Request::Config)?;
                if cli.json {
                    return output(v, true);
                }
                print!("{}", serde_yaml_ng::to_string(&v)?);
                return Ok(());
            }
            ConfigCmd::Gate { repo, command } => Request::Gate { repo, command },
            ConfigCmd::Apply { file } => Request::Apply {
                settings: Box::new(serde_yaml_ng::from_str(&read_input(&file)?)?),
            },
            ConfigCmd::Set { pointer, value } => {
                let mut cfg = ipc::call(&ws, Request::Config)?;
                *cfg.pointer_mut(&pointer)
                    .context("unknown configuration pointer; use `config apply` for new keys")? =
                    serde_yaml_ng::from_str(&value)?;
                Request::Apply {
                    settings: Box::new(serde_json::from_value(cfg)?),
                }
            }
        },
        Action::Init { .. }
        | Action::Demo { .. }
        | Action::Doctor
        | Action::Mcp
        | Action::Hook { .. }
        | Action::DemoAgent { .. } => unreachable!(),
        #[cfg(windows)]
        Action::ManagedChild { .. } => unreachable!(),
    };
    let result = ipc::call(&ws, req)?;
    if let Some(selection) = result.get("selection") {
        let pinned = selection["pinned"].as_object().into_iter().flatten();
        for (profile, model) in pinned {
            eprintln!("warning: the catalog is not used for {profile:?}; that profile is pinned to {model}. Set /routing/{}/{profile}/model to auto to use it.",
                selection["driver"].as_str().unwrap_or("driver"));
        }
    }
    output(result, cli.json)
}
fn output(v: Value, compact: bool) -> Result<()> {
    if compact {
        println!("{}", serde_json::to_string(&v)?);
    } else {
        println!("{}", serde_json::to_string_pretty(&v)?);
    }
    Ok(())
}
fn up(ws: &Workspace) -> Result<()> {
    match ipc::call(ws, Request::Status) {
        Ok(_) => return Ok(()),
        Err(e)
            if e.chain()
                .filter_map(|c| c.downcast_ref::<io::Error>())
                .any(|e| {
                    matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    )
                }) => {}
        Err(e) => return Err(e),
    }
    ensure!(
        std::env::var_os("BRIGADE_RUN_TOKEN").is_none(),
        "a managed run cannot start a host"
    );
    let run = ws.dir.join("run");
    fs::create_dir_all(&run)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(run.join("host.log"))?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--workspace")
        .arg(&ws.root)
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // The host must outlive the terminal that started `brigade ui`.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0200 | 0x0800_0000);
    }
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if ipc::call(ws, Request::Status).is_ok() {
            return Ok(());
        }
        if let Some(s) = child.try_wait()? {
            bail!("host exited ({s}); see {}", run.join("host.log").display())
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            bail!(
                "host startup timed out; see {}",
                run.join("host.log").display()
            )
        }
        thread::sleep(Duration::from_millis(50));
    }
}
