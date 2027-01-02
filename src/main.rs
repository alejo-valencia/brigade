mod board;
mod credits;
mod git;
mod mail;
mod old;
mod page;
mod project;
mod queue;
mod report;
mod shell;
mod term;
mod tickets;
mod tmux;
mod view;
mod watch;
mod work;
use anyhow::{bail, ensure, Context, Result};
use clap::{Args, Parser, Subcommand};
use project::{Project, MAIN};
use queue::Seen;
use std::io::{self, IsTerminal, Read, Write};
use tickets::{numbers, New};
use tmux::{now, Session};
use work::{About, Question, Wait};

#[derive(Parser)]
#[command(
    version,
    about = "A queue for GitHub Copilot. It works on your list of tickets, and asks you only what you must decide.\nWithout a command, brigade opens the queue in this folder."
)]
struct Cli {
    #[command(subcommand)]
    action: Option<Action>,
}
#[derive(Args)]
struct Add {
    /// The first line is the title. Use - to read it from standard input
    #[arg(allow_hyphen_values = true)]
    text: String,
    /// The folder of the work, from the folder that contains .brigade
    #[arg(long = "in", value_name = "FOLDER")]
    folder: Option<String>,
    /// Start it when these tickets are merged, for example 3,4
    #[arg(long, value_name = "TICKETS")]
    after: Option<String>,
    /// Start it before all other tickets
    #[arg(long)]
    first: bool,
    /// Do not start it before `brigade ready`
    #[arg(long)]
    draft: bool,
    /// Work in the folder itself, for example for a live system
    #[arg(long)]
    no_checkout: bool,
    /// The model for this ticket
    #[arg(long)]
    model: Option<String>,
}
#[derive(Subcommand)]
enum Action {
    /// Prepare this folder: find its repositories, and write the settings and the rules
    Init,
    /// Start the queue without opening it, for example on a server
    Up,
    /// Put a ticket into the queue
    Add(Add),
    /// Show the questions, the open tickets and the last results
    List {
        /// Show all results
        #[arg(long)]
        all: bool,
    },
    /// Show everything about a ticket
    Show { ticket: String },
    /// Answer the question of a ticket
    Answer {
        ticket: String,
        /// Without a text, accept the recommendation
        #[arg(allow_hyphen_values = true)]
        text: Option<String>,
    },
    /// Say something to the agent of a ticket
    Tell {
        ticket: String,
        /// Use - to read it from standard input
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Start drafts, or continue tickets after `brigade hold`
    Ready {
        #[arg(required = true)]
        tickets: Vec<String>,
    },
    /// Stop a ticket for now. Its work stays
    Hold { ticket: String },
    /// Take a ticket out of the queue. Its commits stay on their branch
    Drop { ticket: String },
    /// Close everything. Open tickets continue at the next start
    Stop,
    /// Show what happened
    Log {
        #[arg(short = 'n', default_value_t = 20)]
        count: usize,
    },
    /// For an agent: test and merge the work, and close the ticket
    Done {
        /// What is different now, how you checked it, and what is open. Use - for standard input
        #[arg(allow_hyphen_values = true)]
        summary: String,
    },
    /// For an agent: ask the user
    Ask {
        /// Use - to read it from standard input
        #[arg(allow_hyphen_values = true)]
        question: String,
        /// What you would do
        #[arg(long, allow_hyphen_values = true)]
        recommend: String,
    },
    /// For an agent: stop until something outside is ready
    Wait {
        reason: String,
        /// Continue when this shell command succeeds
        #[arg(long, value_name = "COMMAND", required_unless_present = "time")]
        until: Option<String>,
        /// Continue after this time, for example 30m
        #[arg(long = "for", value_name = "TIME", value_parser = shell::seconds, conflicts_with = "until")]
        time: Option<i64>,
        /// The time between two looks. Without it, the time grows from 1 to 15 minutes
        #[arg(long, value_parser = shell::seconds, requires = "until")]
        every: Option<i64>,
    },
    /// Run a command while no other ticket uses the same thing, for example a test database
    Lock {
        name: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    #[command(hide = true)]
    RunAgent { name: String },
    #[command(hide = true)]
    Watch,
    #[command(hide = true)]
    Page { number: String },
}

const WARNING: &str = "The agents can do everything on this computer that you can do, without a question.\nUse them only with repositories that you trust.";

fn main() {
    match execute() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("brigade: {e:#}");
            std::process::exit(1)
        }
    }
}
fn text(argument: String) -> Result<String> {
    if argument != "-" {
        return Ok(argument);
    }
    let mut text = String::new();
    io::stdin().read_to_string(&mut text)?;
    Ok(text)
}
fn yes(question: &str) -> Result<bool> {
    print!("{question} [Y/n] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    let read = io::stdin().read_line(&mut answer)?;
    let answer = answer.trim().to_ascii_lowercase();
    Ok(read > 0 && matches!(answer.as_str(), "" | "y" | "yes"))
}
fn init() -> Result<Project> {
    let (project, found) = Project::init(&std::env::current_dir()?)?;
    println!("Created {}", project.dir.display());
    println!("  settings.yml   the commands for each repository. Look at them now:");
    for (folder, commands) in &found {
        let check = match &commands.check {
            Some(command) => format!("tests with `{command}` before each merge"),
            None => "has no test command, so nothing is tested before a merge".into(),
        };
        println!("                 {folder}: {check}");
    }
    println!("  RULES.md       what every agent must know");
    if project.dir.join("old/TEAM.md").exists() {
        println!("The rules of your old team are in .brigade/old/TEAM.md. Copy what is still true to RULES.md.");
    }
    Ok(project)
}
fn open() -> Result<()> {
    let person = io::stdin().is_terminal() && io::stdout().is_terminal();
    let project = match Project::find()? {
        Some(project) => project,
        None if person => {
            if Project::find_old()?.is_some() {
                println!("This folder has a team of an older Brigade. The new Brigade is different: each");
                println!("ticket gets one agent, and there are no roles. Your tickets stay, and the files");
                println!("of the team move to .brigade/old.\n\n{WARNING}\n");
            } else {
                println!("Brigade is new in this folder. It creates .brigade with its settings, its rules");
                println!("and your tickets.\n\n{WARNING}\n");
            }
            ensure!(yes("Continue?")?, "nothing changed");
            init()?
        }
        None => bail!("prepare this folder first with `brigade init`"),
    };
    project.settings()?;
    if !person {
        println!("{}", list(&project, 5)?);
        return Ok(());
    }
    let live = match Session::find(&project)? {
        Some(s) => s.pane(MAIN)?.is_some(),
        None => false,
    };
    let earlier = !project.run(MAIN).conversation.is_empty();
    if !live && earlier && !yes("Continue the last conversation?")? {
        project.forget_conversation()?;
    }
    Session::open(&project, true)?.attach()
}
fn list(project: &Project, results: usize) -> Result<String> {
    let session = Session::find(project)?;
    let panes = session.as_ref().map_or(Ok(Vec::new()), Session::panes)?;
    let see = |ticket: tickets::Ticket| {
        let pane = panes.iter().find(|p| p.name == ticket.number).cloned();
        let mut run = project.run(&ticket.number);
        run.credits = project.credits(&ticket.number);
        Seen {
            busy: pane.is_some() && project.is_busy(&ticket.number),
            run,
            pane,
            screen: Vec::new(),
            ticket,
        }
    };
    let all: Vec<_> = project.tickets().into_iter().map(see).collect();
    let mut text = project.board(&all).text(results);
    if session.is_none() {
        text.push_str("\nThe queue is closed. `brigade` opens it.");
    }
    Ok(text)
}
fn show(project: &Project, number: &str) -> Result<()> {
    let ticket = project.ticket(number)?;
    let run = project.run(&ticket.number);
    println!("{}", std::fs::read_to_string(&ticket.file)?.trim_end());
    println!("\n---\nfile: {}", ticket.file.display());
    if let Some(checkout) = &run.checkout {
        println!("checkout: {}", checkout.path.display());
        println!("branch: {} for {}", checkout.branch, checkout.target);
    }
    if let Some(wait) = &run.wait {
        println!("waits for: {}", wait.reason);
        if let Some(command) = &wait.until {
            println!("until: {command}");
        }
        println!("next look: {}", board::clock(wait.next));
    }
    let used = project.credits(&ticket.number);
    println!("credits: {}", credits::aic(used));
    Ok(())
}
fn log(project: &Project, count: usize) {
    let entries = project.entries();
    for e in &entries[entries.len().saturating_sub(count)..] {
        let text = e.text.trim().replace('\n', "\n  ");
        let colon = if text.is_empty() { "" } else { ": " };
        println!(
            "{} {} {}{colon}{text}",
            board::clock(e.at),
            e.ticket,
            e.what
        );
    }
}
fn stop(project: &Project) -> Result<&'static str> {
    let Some(session) = Session::find(project)? else {
        return Ok("The queue is closed already.");
    };
    // The list ends first, so that it does not open the sessions again.
    for pane in session.panes()?.iter().filter(|p| p.name == tmux::LIST) {
        tmux::close(pane)?;
    }
    if let Some(session) = Session::find(project)? {
        let mut panes = session.panes()?;
        // This command can run in the user's session, and ends together with it.
        panes.sort_by_key(|p| p.name == MAIN);
        for pane in panes {
            tmux::close(&pane)?;
        }
    }
    Ok("The queue is closed. Open tickets continue at the next start.")
}

fn execute() -> Result<i32> {
    let action = match Cli::parse().action {
        None => return open().map(|()| 0),
        Some(Action::Init) => {
            init()?;
            println!("\n{WARNING}\n\nOpen the queue with `brigade`.");
            return Ok(0);
        }
        Some(action) => action,
    };
    let project = Project::find()?.context("prepare this folder first with `brigade init`")?;
    match action {
        Action::Init => unreachable!("handled above"),
        Action::Up => {
            project.settings()?;
            Session::open(&project, false)?;
            println!("The queue works. `brigade` shows it.");
        }
        Action::Add(add) => {
            let own = Project::own_ticket().ok();
            // An agent can find new work, but only the user decides about it.
            let draft = add.draft || own.is_some();
            let here = own.and_then(|n| project.ticket(&n).ok()).map(|t| t.folder);
            let ticket = project.add(New {
                text: text(add.text)?,
                folder: add.folder.or(here),
                after: numbers(&add.after.unwrap_or_default()),
                first: add.first,
                draft,
                direct: add.no_checkout,
                model: add.model,
            })?;
            let (number, title) = (ticket.number, ticket.title);
            println!(
                "{} {number}: {title}",
                if draft { "Draft" } else { "Added" }
            );
            if std::env::var_os("BRIGADE_SESSION").is_some() {
                // A reviewer of Copilot can read this, and it must not start the work again.
                println!("The task of this session is complete for this ticket. Its own agent builds, tests and merges it now, and this session must not do it.");
            } else if Session::find(&project)?.is_none() {
                println!("The queue is closed. `brigade` opens it, and then the work starts.");
            }
        }
        Action::List { all } => {
            println!("{}", list(&project, if all { usize::MAX } else { 5 })?);
        }
        Action::Show { ticket } => show(&project, &ticket)?,
        Action::Answer { ticket, text: own } => {
            let own = own.map(text).transpose()?.unwrap_or_default();
            println!("{}", project.answer(&ticket, &own)?);
        }
        Action::Tell { ticket, text: own } => println!("{}", project.tell(&ticket, &text(own)?)?),
        Action::Ready { tickets } => {
            for ticket in tickets {
                println!("{}", project.ready(&ticket)?);
            }
        }
        Action::Hold { ticket } => println!("{}", project.hold(&ticket)?),
        Action::Drop { ticket } => println!("{}", project.drop_ticket(&ticket)?),
        Action::Stop => println!("{}", stop(&project)?),
        Action::Log { count } => log(&project, count),
        Action::Done { summary } => {
            println!(
                "{}",
                project.finish(&Project::own_ticket()?, &text(summary)?)?
            );
        }
        Action::Ask {
            question,
            recommend,
        } => {
            let question = Question {
                text: text(question)?,
                recommend,
                about: About::Work,
            };
            println!("{}", project.ask(&Project::own_ticket()?, question)?);
        }
        Action::Wait {
            reason,
            until,
            time,
            every,
        } => {
            let first = time.or(every).unwrap_or_else(|| report::pause(0));
            let wait = Wait {
                reason,
                until,
                every,
                since: now(),
                next: now() + first,
                tries: 0,
                copilot: false,
            };
            println!("{}", project.wait(&Project::own_ticket()?, wait)?);
        }
        Action::Lock { name, command } => {
            let number = Project::own_ticket().ok();
            let _busy = number.as_ref().map(|n| project.busy(n)).transpose()?;
            let who = number.map_or("The user".into(), |n| format!("Ticket {n}"));
            return project.with_lock(&name, &who, &command);
        }
        Action::RunAgent { name } => project.run_agent(&name)?,
        Action::Watch => watch::watch(&project)?,
        Action::Page { number } => project.show_page(&number)?,
    }
    Ok(0)
}
