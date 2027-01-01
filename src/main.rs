mod agents;
mod credits;
mod mail;
mod page;
mod team;
mod term;
mod tickets;
mod tmux;
mod view;
mod watch;
use agents::Start;
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use credits::aic;
use mail::Kind;
use std::io::{self, IsTerminal, Read, Write};
use team::{Team, MAIN};
use tmux::Session;

#[derive(Parser)]
#[command(
    version,
    about = "A team of Copilot sessions in tmux that follows your written rules.\nWithout a command, brigade opens the team."
)]
struct Cli {
    #[command(subcommand)]
    action: Option<Action>,
}
#[derive(Subcommand)]
enum Action {
    /// Create the files of a team in this folder
    Init,
    /// Show each agent, what it does, its work now, and the credits
    List,
    /// Open a terminal for an agent and give it work
    Start {
        agent: String,
        /// Use - to read it from standard input
        #[arg(allow_hyphen_values = true)]
        work: String,
        #[arg(long)]
        model: Option<String>,
        /// Start its checkout at this branch or commit
        #[arg(long, value_name = "COMMIT")]
        at: Option<String>,
        /// Open its last conversation and checkout again
        #[arg(long = "continue", conflicts_with = "at")]
        again: bool,
    },
    /// Send a message to an open agent, or to `user`
    Send {
        to: String,
        /// Use - to read it from standard input
        #[arg(allow_hyphen_values = true)]
        message: String,
        /// The agent has nothing to report after this message, so its silence is not a problem
        #[arg(long)]
        no_answer: bool,
    },
    /// Show the screen of an agent
    Read { agent: String },
    /// Close the terminal of an agent. Its commits stay
    Stop {
        #[arg(required_unless_present = "all")]
        agent: Option<String>,
        /// Close all agents and the team
        #[arg(long)]
        all: bool,
    },
    /// Show the last messages
    Log {
        #[arg(short = 'n', default_value_t = 20)]
        count: usize,
    },
    #[command(hide = true)]
    RunAgent { name: String },
    #[command(hide = true)]
    Watch,
    #[command(hide = true)]
    ShowTicket { number: String },
}

const WARNING: &str = "The agents can do everything on this computer that you can do, without a question.\nUse them only with repositories that you trust.";

fn main() {
    if let Err(e) = execute() {
        eprintln!("brigade: {e:#}");
        std::process::exit(1)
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
    Ok(read > 0
        && matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "" | "y" | "yes"
        ))
}
fn init() -> Result<Team> {
    let (team, names) = Team::init(&std::env::current_dir()?)?;
    println!("Created {}", team.dir.display());
    println!("  TEAM.md   the rules of the team. Read and change them");
    println!("  agents/   one file for each agent: {}", names.join(", "));
    Ok(team)
}
fn open() -> Result<()> {
    let person = io::stdin().is_terminal() && io::stdout().is_terminal();
    let team = match Team::find()? {
        Some(team) => team,
        None if person => {
            println!("This folder has no team yet. Brigade creates .brigade with the rules of the");
            println!("team and one file for each agent.\n\n{WARNING}\n");
            anyhow::ensure!(yes("Create the team?")?, "nothing changed");
            init()?
        }
        None => anyhow::bail!("no team here; create one with `brigade init`"),
    };
    if !person {
        return list(&team);
    }
    let live = match Session::find(&team)? {
        Some(s) => s.pane(MAIN)?.is_some(),
        None => false,
    };
    let earlier = team
        .last_run(MAIN)
        .is_some_and(|r| !r.conversation.is_empty());
    if !live && earlier && !yes("Continue the last conversation?")? {
        team.forget_conversation()?;
    }
    Session::open(&team)?.attach()
}
fn list(team: &Team) -> Result<()> {
    let cards = team.cards()?;
    for card in &cards {
        let mut head = format!("{}: {}", card.agent.name, card.state());
        if let Some(credits) = card.session {
            head.push_str(&format!(", {} in this session", aic(credits)));
        }
        println!("{head}");
        println!("  does: {}", card.agent.does);
        if card.agent.name != MAIN && card.run.is_some() {
            println!("  work: {}", card.details().join("\n  "));
        }
    }
    let tickets = team.tickets();
    if !tickets.is_empty() {
        println!("open tickets:");
    }
    for ticket in tickets {
        println!("  {}: {}", ticket.head(), ticket.title);
    }
    let costs = team.costs(&team.entries(), &cards)?;
    let total: f64 = costs.iter().map(|c| c.1).sum();
    if total > 0.0 {
        println!("total of all sessions: {}", aic(total));
        for (name, credits) in costs {
            println!("  {name}: {}", aic(credits));
        }
    }
    Ok(())
}

fn execute() -> Result<()> {
    let action = match Cli::parse().action {
        None => return open(),
        Some(Action::Init) => {
            init()?;
            println!("\n{WARNING}\n\nOpen the team with `brigade`.");
            return Ok(());
        }
        Some(action) => action,
    };
    let team = Team::find()?.context("no team here; create one with `brigade init`")?;
    match action {
        Action::Init => unreachable!("handled above"),
        Action::List => list(&team)?,
        Action::Start {
            agent,
            work,
            model,
            at,
            again,
        } => {
            let order = Start {
                agent: &agent,
                work: &text(work)?,
                model,
                at: at.as_deref(),
                again,
            };
            println!("{}", team.start(order)?);
        }
        Action::Send {
            to,
            message,
            no_answer,
        } => {
            let kind = if no_answer { Kind::Info } else { Kind::Message };
            println!("{}", team.send(&to, &text(message)?, kind)?);
        }
        Action::Read { agent } => {
            team.agent(&agent)?;
            let session = Session::find(&team)?.context("the team is not open; run `brigade`")?;
            let panes = session.panes()?;
            let pane = panes.iter().find(|p| p.agent == agent);
            let pane = pane.with_context(|| format!("{agent} is not open"))?;
            println!("{}", tmux::readable(&tmux::screen(pane)?));
        }
        Action::Stop { all: true, .. } => println!("{}", team.stop_all()?),
        Action::Stop { agent, .. } => {
            println!("{}", team.stop(&agent.unwrap_or_default())?)
        }
        Action::Log { count } => {
            let entries = team.entries();
            for e in &entries[entries.len().saturating_sub(count)..] {
                let time = watch::clock(e.at);
                match e.kind {
                    Kind::Work => println!("{time} {} started {}:", e.from, e.to),
                    Kind::Message | Kind::Info => println!("{time} {} to {}:", e.from, e.to),
                    Kind::Silent => println!("{time} Brigade to {}:", e.to),
                    Kind::Stop if e.from == e.to => println!("{time} {} ended:", e.to),
                    Kind::Stop => println!("{time} {} stopped {}:", e.from, e.to),
                }
                let text = if e.kind == Kind::Silent {
                    format!("{} {}", e.from, e.text)
                } else {
                    e.text.clone()
                };
                if !text.is_empty() {
                    println!("  {}", text.trim().replace('\n', "\n  "));
                }
            }
        }
        Action::RunAgent { name } => team.run_agent(&name)?,
        Action::Watch => watch::watch(&team)?,
        Action::ShowTicket { number } => team.show_ticket(&number)?,
    }
    Ok(())
}
