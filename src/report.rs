//! What an agent says about its ticket, and what the user says to it.
use crate::{
    credits::aic,
    git::Stop,
    project::Project,
    shell::Job,
    tickets::{State, Ticket},
    tmux::now,
    work::{About, Question, Run, Wait},
};
use anyhow::{bail, ensure, Context, Result};

/// A test run that takes longer than this hangs.
const CHECK_MINUTES: u64 = 60;
/// An `until` command looks at something. It does not do the work.
pub const UNTIL_MINUTES: u64 = 5;

/// What an agent does after `done`, `ask` and `wait`.
const END: &str = "End your turn now.";

impl Project {
    /// Change a ticket while no other program changes it.
    fn change<T>(
        &self,
        number: &str,
        change: impl FnOnce(&Ticket, &mut Run) -> Result<T>,
    ) -> Result<T> {
        let _guard = self.guard()?;
        let ticket = self.ticket(number)?;
        let mut run = self.run(&ticket.number);
        let value = change(&ticket, &mut run)?;
        self.save(&ticket.number, &run)?;
        Ok(value)
    }
    /// The ticket is complete: test it on top of the newest state, and merge it.
    pub fn finish(&self, number: &str, summary: &str) -> Result<String> {
        let summary = summary.trim();
        ensure!(
            !summary.is_empty(),
            "say what is different now, how you checked it, and what is still open"
        );
        let _busy = self.busy(number)?;
        let ticket = self.ticket(number)?;
        ensure!(
            ticket.state.open() && ticket.state != State::Publishing,
            "this ticket is {}",
            ticket.state.name()
        );
        let run = self.run(number);
        let commands = self.settings()?.repository(&ticket.folder);
        let mut said = Vec::new();
        let mut merged = false;
        if let Some(checkout) = &run.checkout {
            checkout.ensure_clean()?;
            let name = format!("the merge of {}", checkout.repo.display());
            let _lock = self.lock(&name, &format!("Ticket {number}"))?;
            if checkout.commits()? > 0 {
                let target = &checkout.target;
                let moved = match checkout.rebase() {
                    Ok(moved) => moved,
                    Err(Stop::Other(error)) => return Err(error),
                    Err(Stop::Conflict(files)) => bail!(
                        "`{target}` has new commits that change the same lines as yours, so nothing is merged. Run `git rebase {target}`, keep the meaning of both sides, test, and run `brigade done` again. The files:\n{files}"
                    ),
                };
                let job = |name: &str, command: &str| {
                    let log = self.run_dir(number).join(format!("{name}.log"));
                    Job::start(command, &run.folder, log, CHECK_MINUTES)?.wait()
                };
                let on_top = if moved {
                    format!(" on top of the new commits in `{target}`")
                } else {
                    String::new()
                };
                // New commits can need new packages.
                for (name, command) in [
                    ("setup", commands.setup.filter(|_| moved)),
                    ("check", commands.check),
                ] {
                    let Some(command) = command else { continue };
                    if let Err(why) = job(name, &command)? {
                        bail!(
                            "`{command}` failed{on_top}, so nothing is merged. Correct this, commit, and run `brigade done` again. {why}"
                        );
                    }
                    if name == "check" {
                        said.push(format!("`{command}` passes{on_top}."));
                    }
                }
                // The user can hold or drop a ticket during its tests.
                let state = self.ticket(number)?.state;
                ensure!(
                    state == ticket.state,
                    "this ticket is {} now, so nothing is merged",
                    state.name()
                );
                checkout.merge()?;
                merged = true;
                said.push(format!("Your work is merged into `{target}`."));
            }
        }
        self.change(number, |ticket, run| {
            run.merged |= merged;
            let publish = run.merged && commands.publish.is_some();
            let state = if publish && (merged || run.unpublished) {
                said.push("The publish command runs now. If it fails, you get its output.".into());
                State::Publishing
            } else {
                State::Done
            };
            run.question = None;
            run.wait = None;
            (run.reminders, run.errors, run.crashes) = (0, 0, 0);
            run.ended = now();
            self.append(ticket, "Result", summary)?;
            self.set_state(ticket, state)
        })?;
        self.record(number, if merged { "merged" } else { "done" }, summary)?;
        said.push(format!("The ticket is complete. {END}"));
        Ok(said.join(" "))
    }
    /// Put a question for the user into the ticket, and stop its work until the answer.
    pub fn ask(&self, number: &str, question: Question) -> Result<String> {
        ensure!(!question.text.trim().is_empty(), "the question is empty");
        ensure!(
            !question.recommend.trim().is_empty(),
            "write with --recommend what you would do, so that the user can accept it"
        );
        let title = self.change(number, |ticket, run| {
            ensure!(
                ticket.state.open(),
                "this ticket is {}",
                ticket.state.name()
            );
            let text = format!(
                "{}\n\n**Recommended:** {}",
                question.text.trim(),
                question.recommend.trim()
            );
            self.append(ticket, "Question", &text)?;
            self.record(number, "asks", question.text.trim())?;
            run.question = Some(question.clone());
            run.wait = None;
            run.ended = now();
            self.set_state(ticket, State::Asks)?;
            Ok(ticket.title.clone())
        })?;
        self.notify(&format!("{number} {title}: {}", question.text))?;
        Ok(format!(
            "The user has your question, and this is a good end for this turn. {END} The answer continues this conversation."
        ))
    }
    /// Answer the question of a ticket. An empty text accepts the recommendation.
    pub fn answer(&self, number: &str, text: &str) -> Result<String> {
        self.change(number, |ticket, run| {
            let number = &ticket.number;
            ensure!(
                ticket.state == State::Asks,
                "ticket {number} has no question. To tell it something, use `brigade tell`"
            );
            let question = run.question.take().unwrap_or(Question {
                text: String::new(),
                recommend: "Continue.".into(),
                about: About::Trouble,
            });
            let own = Some(text.trim()).filter(|t| !t.is_empty());
            let answer = own.unwrap_or(question.recommend.trim());
            self.append(ticket, "Answer", answer)?;
            self.record(number, "answered", answer)?;
            if question.about == About::Limit {
                let limit = self.settings()?.limit;
                run.limit = run.credits.ceil() as u32 + limit;
            }
            let prompt = match question.about {
                About::Limit => own.map_or("Continue.".into(), |t| format!("The user says:\n{t}")),
                _ => format!("The user answers your question:\n{answer}"),
            };
            // A ticket that did not start yet gets the answer with its text.
            run.prompt = (!run.conversation.is_empty()).then_some(prompt);
            (run.reminders, run.errors, run.crashes) = (0, 0, 0);
            self.set_state(ticket, State::Ready)?;
            Ok(format!("{number} continues with: {answer}"))
        })
    }
    /// Stop the work until something outside is ready.
    pub fn wait(&self, number: &str, wait: Wait) -> Result<String> {
        ensure!(
            !wait.reason.trim().is_empty(),
            "say what the ticket waits for"
        );
        let run = self.run(number);
        if let Some(command) = &wait.until {
            let _busy = self.busy(number)?;
            let log = self.run_dir(number).join("until.log");
            if Job::start(command, &run.folder, log, UNTIL_MINUTES)?
                .wait()?
                .is_ok()
            {
                return Ok(format!(
                    "`{command}` succeeds already, so there is nothing to wait for. Continue."
                ));
            }
        }
        self.change(number, |ticket, run| {
            ensure!(
                ticket.state.open(),
                "this ticket is {}",
                ticket.state.name()
            );
            self.record(number, "waits", wait.reason.trim())?;
            run.wait = Some(wait);
            run.question = None;
            run.ended = now();
            self.set_state(ticket, State::Waits)
        })?;
        Ok(format!(
            "This ticket waits without using credits, and this is a good end for this turn. {END} The conversation continues when the wait is over."
        ))
    }
    /// End a wait. `why` is the first text that the agent gets.
    pub fn end_wait(&self, number: &str, why: &str) -> Result<()> {
        self.change(number, |ticket, run| {
            run.wait = None;
            run.prompt = Some(why.into());
            self.set_state(ticket, State::Ready)
        })
    }
    /// Look again later.
    pub fn wait_longer(&self, number: &str) -> Result<()> {
        self.change(number, |_, run| {
            if let Some(wait) = &mut run.wait {
                wait.tries += 1;
                wait.next = now() + wait.every.unwrap_or_else(|| pause(wait.tries));
            }
            Ok(())
        })
    }
    /// Copilot itself has a problem, for example no connection. Try again later.
    pub fn wait_for_copilot(&self, number: &str, reason: &str) -> Result<()> {
        self.change(number, |ticket, run| {
            let recent = now() - run.error_at < 2 * 3600;
            run.errors = if recent { run.errors + 1 } else { 1 };
            run.error_at = now();
            self.record(number, "waits", reason)?;
            run.wait = Some(Wait {
                reason: reason.into(),
                until: None,
                every: None,
                since: now(),
                next: now() + pause(run.errors - 1),
                tries: 0,
                copilot: true,
            });
            run.ended = now();
            self.set_state(ticket, State::Waits)
        })
    }
    /// The result of the publish command.
    pub fn published(
        &self,
        number: &str,
        command: &str,
        outcome: Result<(), String>,
    ) -> Result<()> {
        self.change(number, |ticket, run| {
            let Err(why) = outcome else {
                run.unpublished = false;
                self.record(number, "published", "")?;
                return self.set_state(ticket, State::Done);
            };
            run.unpublished = true;
            self.record(number, "not published", &why)?;
            let repo = run.checkout.as_ref().map(|c| c.repo.display().to_string());
            run.prompt = Some(format!(
                "Your work is merged, but the publish command failed in {}: `{command}`. {why}\n\nFind the cause. If it is in the code, correct it in your checkout and commit. If it is outside and ends by itself, use `brigade wait`. If only the user can solve it, use `brigade ask`. Then run `brigade done` again: it starts the publish command again.",
                repo.unwrap_or_default()
            ));
            self.set_state(ticket, State::Ready)
        })
    }
    /// Give a text to the agent of a ticket.
    pub fn tell(&self, number: &str, text: &str) -> Result<String> {
        let text = text.trim();
        ensure!(!text.is_empty(), "the text is empty");
        self.change(number, |ticket, run| {
            let number = &ticket.number;
            match ticket.state {
                State::Asks => bail!("{number} waits for an answer: use `brigade answer {number}`"),
                State::Done | State::Dropped | State::Publishing => bail!(
                    "{number} is {}. Add a new ticket with `--after {number}`",
                    ticket.state.name()
                ),
                _ => {}
            }
            self.append(ticket, "Note of the user", text)?;
            self.record(number, "told", text)?;
            if run.conversation.is_empty() {
                return Ok(format!("The text is in ticket {number}."));
            }
            self.post(number, &format!("The user says:\n{text}"))?;
            if ticket.state == State::Waits {
                run.wait = None;
                self.set_state(ticket, State::Ready)?;
            }
            Ok(format!("{number} gets it."))
        })
    }
    /// Start a draft, or continue a ticket that the user held.
    pub fn ready(&self, number: &str) -> Result<String> {
        self.change(number, |ticket, _| {
            ensure!(
                ticket.state == State::Draft,
                "{} is {}",
                ticket.number,
                ticket.state.name()
            );
            self.record(&ticket.number, "ready", "")?;
            self.set_state(ticket, State::Ready)?;
            Ok(format!("{} is in the queue.", ticket.number))
        })
    }
    /// Stop a ticket until `brigade ready`. Its work stays.
    pub fn hold(&self, number: &str) -> Result<String> {
        self.change(number, |ticket, run| {
            ensure!(
                ticket.state.open() && ticket.state != State::Publishing,
                "{} is {}",
                ticket.number,
                ticket.state.name()
            );
            run.wait = None;
            run.question = None;
            self.record(&ticket.number, "held", "")?;
            self.set_state(ticket, State::Draft)?;
            let number = &ticket.number;
            Ok(format!(
                "{number} stops. `brigade ready {number}` continues it."
            ))
        })
    }
    /// Take a ticket out of the queue. Tickets that need it do not start alone.
    pub fn drop_ticket(&self, number: &str) -> Result<String> {
        let mut said = self.change(number, |ticket, run| {
            ensure!(
                ticket.state.open(),
                "{} is {}",
                ticket.number,
                ticket.state.name()
            );
            run.wait = None;
            run.question = None;
            run.ended = now();
            self.record(&ticket.number, "dropped", "")?;
            self.set_state(ticket, State::Dropped)?;
            let mut said = format!("Dropped {}.", ticket.number);
            if let Some(c) = run.checkout.as_ref().filter(|_| !run.merged) {
                said.push_str(&format!(" Its commits stay on the branch {}.", c.branch));
            }
            Ok(said)
        })?;
        let dropped = self.ticket(number)?.number;
        for next in self.tickets() {
            if next.state == State::Ready && next.after.contains(&dropped) {
                self.hold(&next.number)?;
                let next = next.number;
                said.push_str(&format!(
                    "\n{next} comes after it, so it is a draft now. `brigade ready {next}` starts it without {dropped}."
                ));
            }
        }
        Ok(said)
    }
    /// The question of a ticket that used all of its credits.
    pub fn ask_for_credits(&self, number: &str) -> Result<()> {
        let run = self.run(number);
        let text = format!(
            "This ticket used {}, and its limit is {} AIC. Continue?",
            aic(run.credits),
            run.limit
        );
        let more = self.settings()?.limit;
        let question = Question {
            text,
            recommend: format!("Continue with {more} AIC more."),
            about: About::Limit,
        };
        self.ask(number, question).map(|_| ())
    }
    pub fn ask_about_trouble(&self, number: &str, text: &str, recommend: &str) -> Result<()> {
        let question = Question {
            text: text.into(),
            recommend: recommend.into(),
            about: About::Trouble,
        };
        self.ask(number, question).map(|_| ())
    }
    /// The ticket of the agent that runs this command.
    pub fn own_ticket() -> Result<String> {
        std::env::var("BRIGADE_TICKET")
            .ok()
            .context("only the agent of a ticket uses this command")
    }
}
/// The seconds until the next try.
pub fn pause(tries: u32) -> i64 {
    let minutes = [1, 2, 5, 10, 15];
    // The tests have faster minutes.
    let minute = std::env::var("BRIGADE_MINUTE").ok();
    let minute = minute.and_then(|s| s.parse().ok()).unwrap_or(60);
    minute * minutes[(tries as usize).min(minutes.len() - 1)]
}
