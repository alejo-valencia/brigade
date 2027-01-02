//! The program beside the user's session. It shows the list and does the work of the queue: it
//! starts and closes sessions, looks at what they wait for, and publishes.
use crate::{
    board::{Board, Section},
    credits::on_screen,
    project::{Project, MAIN},
    queue::{next, to_publish, Seen, Step, BUSY},
    report::UNTIL_MINUTES,
    shell::Job,
    term::{Event, Screen},
    tickets::{State, Ticket},
    tmux::{self, now, tmux, Pane, Session},
    view::{Act, View},
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::HashMap,
    fs::{File, TryLockError},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

/// The title of a question form of Copilot.
const FORM: &str = "Copilot needs information.";
/// A window with fewer columns has no space for the list beside the user's session.
const NARROW: usize = 90;
/// A publish command can wait for the tests of a server.
const PUBLISH_MINUTES: u64 = 6 * 60;
const MOST_WAIT: i64 = 7 * 86400;
const REMINDER: &str = "Your turn ended, but this ticket is still open. If it is complete, run `brigade done`. If only the user can decide something, run `brigade ask`. If something outside is not ready, run `brigade wait`. If one of your commands still runs, wait for its end.";

/// Where the list is, and in how much space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Place {
    /// The columns of its window.
    total: usize,
    /// The user's session is in the same window.
    beside: bool,
    /// The terminal of the person has no space for both, for example a phone.
    narrow: bool,
}
impl Place {
    /// Give the list a useful width beside the user's session, or a window of its own.
    fn correct(self, own: &str, session: &Session, main: &str) -> Result<()> {
        let columns = (self.total / 3).clamp(30, 56).to_string();
        let window = session.target(tmux::LIST_WINDOW);
        let args: &[&str] = match (self.beside, self.narrow) {
            (true, true) => &["break-pane", "-d", "-n", "queue", "-s", own, "-t", &window],
            (false, false) => &["join-pane", "-d", "-h", "-l", "40", "-s", own, "-t", main],
            (true, false) => &["resize-pane", "-t", own, "-x", &columns],
            (false, true) => return Ok(()),
        };
        tmux(args)?;
        Ok(())
    }
}
/// Open a ticket above the windows of the person who asked for it.
fn open_ticket(project: &Project, session: &Session, number: &str) -> Result<Child> {
    let client = session.client()?.context("nobody looks at the queue")?;
    let width = client.width.saturating_sub(4).min(110);
    let most = client.height.saturating_sub(3);
    // The frame of the window needs two lines.
    let height = (project.page_height(number, width.saturating_sub(2))? + 2).min(most);
    let popup = Command::new("tmux")
        .args(["-u", "display-popup", "-E", "-b", "rounded"])
        .args(["-c", &client.name, "-w", &width.to_string()])
        .args(["-h", &height.to_string()])
        .args(["-S", "fg=#ea580c", "-T", &format!(" Ticket {number} ")])
        .args(["-e", &format!("BRIGADE_ROOT={}", project.root.display())])
        .arg(std::env::current_exe()?)
        .args(["page", number])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    popup.context("open the ticket")
}

/// A publish command that runs now.
struct Publishing {
    number: String,
    command: String,
    job: Job,
}
struct Watch<'a> {
    project: &'a Project,
    own: String,
    patience: i64,
    all: Vec<Seen>,
    board: Board,
    /// The user's session.
    main: Option<Pane>,
    /// It was open since this program started.
    had_main: bool,
    /// Something was open at the last look.
    active: bool,
    /// The place at the last look.
    place: Place,
    /// The options of the strip that are set already.
    states: HashMap<String, String>,
    popups: Vec<Child>,
    looks: HashMap<String, Job>,
    publishing: HashMap<PathBuf, Publishing>,
}
impl Watch<'_> {
    /// Look at everything one time, and do the next steps.
    fn look(&mut self, view: &mut View) -> Result<()> {
        self.popups.retain_mut(|p| matches!(p.try_wait(), Ok(None)));
        let format = "#{window_width} #{window_index} #{pane_active}";
        let own = tmux(&["display-message", "-p", "-t", &self.own, format])?;
        let [total, window, active] = own.split(' ').collect::<Vec<_>>()[..] else {
            anyhow::bail!("tmux did not tell the place of the list");
        };
        view.tick(active == "1");
        let session = Session::find(self.project)?.context("the session is gone")?;
        let panes = session.panes()?;
        self.main = panes.iter().find(|p| p.name == MAIN).cloned();
        view.main = self.main.is_some();
        self.had_main |= view.main;
        self.all = self.see(&panes)?;
        let problem = self.work(&session).err();
        // A step changes what a person must see.
        self.all = self.see(&session.panes()?)?;
        self.board = self.project.board(&self.all);
        self.board.problem = problem.map(|p| format!("{p:#}"));
        self.tell_the_end(&session)?;
        self.arrange(&session, total.parse()?, window)
    }
    fn see(&self, panes: &[Pane]) -> Result<Vec<Seen>> {
        let see = |ticket: Ticket| {
            let number = ticket.number.as_str();
            let pane = panes.iter().find(|p| p.name == number).cloned();
            let screen = pane.as_ref().map(tmux::screen).transpose();
            let mut run = self.project.run(number);
            let shown = screen.as_ref().ok().and_then(|s| on_screen(s.as_ref()?));
            let ended = pane.is_none() && self.project.run_dir(number).join("usage.json").exists();
            if ended {
                let _guard = self.project.guard()?;
                run = self.project.run(number);
                self.project.settle(number, &mut run);
                self.project.save(number, &run)?;
            } else if shown.is_some_and(|shown| shown > run.credits) {
                self.project.count(number, shown)?;
                run = self.project.run(number);
            }
            Ok(Seen {
                busy: pane.is_some() && self.project.is_busy(number),
                // The pane can close between two commands.
                screen: screen.ok().flatten().unwrap_or_default(),
                ticket,
                run,
                pane,
            })
        };
        self.project.tickets().into_iter().map(see).collect()
    }
    /// One ticket with a problem must not stop the others, so the first problem comes at the end.
    fn work(&mut self, session: &Session) -> Result<()> {
        let all = std::mem::take(&mut self.all);
        let mut problem = Ok(());
        for seen in &all {
            let done = self.step(session, seen);
            let number = &seen.ticket.number;
            problem = problem.and(done.with_context(|| format!("ticket {number}")));
        }
        let slots = self.project.settings().map(|s| s.agents);
        for number in next(&all, *slots.as_ref().unwrap_or(&0)) {
            if let Err(error) = self.project.begin(session, &number) {
                let text = format!("This ticket cannot start: {error:#}");
                let asked = self.project.ask_about_trouble(&number, &text, "Try again.");
                problem = problem.and(asked);
            }
        }
        problem.and(slots.map(|_| ())).and(self.publish(&all))
    }
    fn step(&mut self, session: &Session, seen: &Seen) -> Result<()> {
        let (project, number) = (self.project, seen.ticket.number.as_str());
        if seen.ticket.state == State::Working && seen.pane.is_some() && !seen.run.fresh {
            project.deliver(session, number)?;
        }
        let close = || seen.pane.as_ref().map_or(Ok(()), tmux::close);
        if let Some(mut job) = self.looks.remove(number) {
            if seen.ticket.state != State::Waits {
                job.stop();
                return Ok(());
            }
            return match job.result()? {
                None => {
                    self.looks.insert(number.into(), job);
                    Ok(())
                }
                Some(outcome) => self.looked(seen, outcome.is_ok()),
            };
        }
        match seen.step(now(), self.patience) {
            Step::Nothing => Ok(()),
            Step::Trust => {
                let pane = seen.pane.as_ref().context("no window")?;
                tmux(&["send-keys", "-t", &pane.id, "Enter"]).map(|_| ())
            }
            Step::Close => close(),
            Step::Limit => {
                project.ask_for_credits(number)?;
                close()
            }
            Step::Remind => {
                {
                    let _guard = project.guard()?;
                    let mut run = project.run(number);
                    run.reminders += 1;
                    project.save(number, &run)?;
                }
                project.record(number, "reminded", "")?;
                project.post(number, REMINDER)?;
                project.deliver(session, number)
            }
            Step::Trouble(text) => {
                let recommend = "Try again.";
                project.ask_about_trouble(number, &text, recommend)?;
                close()
            }
            Step::Copilot(reason) => {
                close()?;
                project.wait_for_copilot(number, &reason)?;
                if project.run(number).errors == 4 {
                    project.notify(&format!("Copilot has a problem: {reason}"))?;
                }
                Ok(())
            }
            Step::Look => {
                let wait = seen.run.wait.as_ref();
                let Some(wait) = wait else {
                    return project.end_wait(number, "Continue.");
                };
                let Some(command) = &wait.until else {
                    let why = if wait.copilot {
                        "A problem of Copilot ended your last turn too early. Continue with the ticket."
                    } else {
                        "The time of your wait is over. Continue with the ticket."
                    };
                    return project.end_wait(number, why);
                };
                let log = project.run_dir(number).join("until.log");
                let job = Job::start(command, &seen.run.folder, log, UNTIL_MINUTES)?;
                self.looks.insert(number.into(), job);
                Ok(())
            }
            Step::Free => {
                let checkout = seen.run.checkout.as_ref().context("no checkout")?;
                if let Some(rest) = checkout.close()? {
                    project.record(number, "note", &rest)?;
                }
                let _guard = project.guard()?;
                let mut run = project.run(number);
                run.checkout = None;
                project.save(number, &run)
            }
        }
    }
    /// An `until` command ended.
    fn looked(&self, seen: &Seen, ready: bool) -> Result<()> {
        let number = seen.ticket.number.as_str();
        let wait = seen.run.wait.as_ref().context("nothing to wait for")?;
        let command = wait.until.as_deref().unwrap_or_default();
        if ready {
            let why = format!(
                "`{command}` succeeds now, so your wait is over ({}). Continue with the ticket.",
                wait.reason
            );
            return self.project.end_wait(number, &why);
        }
        if now() - wait.since > MOST_WAIT {
            let text = format!(
                "This ticket waits for 7 days: {}. `{command}` still fails.",
                wait.reason
            );
            return self
                .project
                .ask_about_trouble(number, &text, "Wait 7 days more.");
        }
        self.project.wait_longer(number)
    }
    fn publish(&mut self, all: &[Seen]) -> Result<()> {
        let mut ended = Vec::new();
        for (repo, running) in &mut self.publishing {
            if let Some(outcome) = running.job.result()? {
                ended.push((repo.clone(), outcome));
            }
        }
        for (repo, outcome) in ended {
            let Some(done) = self.publishing.remove(&repo) else {
                continue;
            };
            self.project
                .published(&done.number, &done.command, outcome)?;
        }
        for seen in to_publish(all) {
            let number = seen.ticket.number.as_str();
            let commands = self.project.settings()?.repository(&seen.ticket.folder);
            let (Some(command), Some(checkout)) = (commands.publish, &seen.run.checkout) else {
                self.project.published(number, "", Ok(()))?;
                continue;
            };
            if self.publishing.contains_key(&checkout.repo) {
                continue;
            }
            let Some(place) = checkout.place_of_target()? else {
                let why = format!("The branch `{}` is not open there.", checkout.target);
                self.project.published(number, &command, Err(why))?;
                continue;
            };
            let log = self.project.run_dir(number).join("publish.log");
            let job = Job::start(&command, &place, log, PUBLISH_MINUTES)?;
            let number = number.to_owned();
            let running = Publishing {
                number,
                command,
                job,
            };
            self.publishing.insert(checkout.repo.clone(), running);
        }
        Ok(())
    }
    /// Tell the user when nothing is left to do.
    fn tell_the_end(&mut self, session: &Session) -> Result<()> {
        let count = |section| self.board.count(section);
        let active = [Section::Working, Section::Waiting, Section::Next];
        let active = active.into_iter().any(|s| count(s) > 0);
        let complete = self.active && !active && count(Section::Needs) == 0;
        self.active = active;
        if complete {
            self.project.notify("All tickets are done.")?;
        }
        if self.had_main && self.main.is_none() && !active {
            // The user left, and nothing is left to do.
            tmux(&["kill-session", "-t", &format!("={}", session.name)])?;
        }
        Ok(())
    }
    /// The point in the tab of each window.
    fn marks(&self) -> Result<Vec<(String, &'static str)>> {
        let mut marks = Vec::new();
        for seen in &self.all {
            if let Some(pane) = &seen.pane {
                let works = seen.ticket.state == State::Working;
                marks.push((pane.id.clone(), if works { "working" } else { "" }));
            }
        }
        if let Some(main) = &self.main {
            let screen = tmux::screen(main)?;
            self.project.count(MAIN, on_screen(&screen))?;
            let has = |text: &str| screen.iter().any(|l| l.contains(text));
            let state = if has(BUSY) {
                "working"
            } else if has(FORM) {
                "asks"
            } else {
                ""
            };
            marks.push((main.id.clone(), state));
        }
        Ok(marks)
    }
    /// Keep the list in its place and the strip up to date.
    fn arrange(&mut self, session: &Session, total: usize, window: &str) -> Result<()> {
        // Each change draws the screen again, so write only changes.
        for (pane, state) in self.marks()? {
            if self.states.insert(pane.clone(), state.into()).as_deref() != Some(state) {
                tmux(&["set-option", "-w", "-t", &pane, "@state", state])?;
            }
        }
        let asks = match self.board.count(Section::Needs) {
            0 => String::new(),
            n => n.to_string(),
        };
        if self.states.get("@asks") != Some(&asks) {
            tmux(&["set-option", "-t", &session.target(""), "@asks", &asks])?;
            self.states.insert("@asks".into(), asks);
        }
        let Some(main) = &self.main else {
            self.place = Place::default();
            return Ok(());
        };
        let place = Place {
            total,
            beside: main.window == window,
            narrow: session.client()?.map_or(total, |c| c.width) < NARROW,
        };
        if place != self.place {
            place.correct(&self.own, session, &main.id)?;
            self.place = place;
        }
        Ok(())
    }
    fn act(&mut self, act: Act, view: &mut View) -> Result<()> {
        let session = Session::find(self.project)?.context("the session is gone")?;
        let (number, mouse) = match act {
            Act::Open(number) => (Some(number), false),
            Act::Click(number) => (Some(number), true),
            Act::Leave => (None, true),
        };
        let pane = self.all.iter().find_map(|s| {
            let mine = Some(&s.ticket.number) == number.as_ref();
            // The window of a ticket with a question closes soon, and its page has the question.
            let works = s.ticket.state == State::Working;
            s.pane.as_ref().filter(|_| mine && works)
        });
        match &self.main {
            // The next key belongs to the user's session again.
            Some(main) if mouse || pane.is_some() => {
                tmux(&["select-pane", "-t", &main.id])?;
                view.focused = false;
            }
            _ => {}
        }
        match (number, pane, &self.main) {
            (Some(_), Some(pane), _) => tmux(&["select-window", "-t", &pane.id])?,
            (Some(number), None, _) => {
                let popup = open_ticket(self.project, &session, &number)?;
                self.popups.push(popup);
                return Ok(());
            }
            (None, _, Some(main)) => tmux(&["select-window", "-t", &main.id])?,
            (None, _, None) => tmux(&["detach-client", "-s", &session.target("")])?,
        };
        Ok(())
    }
}
/// Two of these programs would start each ticket two times.
fn only_one(project: &Project) -> Result<File> {
    let file = File::create(project.dir.join("run/queue"))?;
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {
                ensure!(Instant::now() < end, "the queue runs already");
                sleep(Duration::from_millis(200));
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}
pub fn watch(project: &Project) -> Result<()> {
    let own = std::env::var("TMUX_PANE").context("this command runs in the window of Brigade")?;
    drop(project.guard()?);
    let _lock = only_one(project)?;
    let patience = std::env::var("BRIGADE_PATIENCE").ok();
    let mut watch = Watch {
        project,
        own,
        patience: patience.and_then(|s| s.parse().ok()).unwrap_or(60),
        all: Vec::new(),
        board: Board::default(),
        main: None,
        had_main: false,
        active: false,
        place: Place::default(),
        states: HashMap::new(),
        popups: Vec::new(),
        looks: HashMap::new(),
        publishing: HashMap::new(),
    };
    let mut screen = Screen::open()?;
    let mut view = View::default();
    view.prefix = tmux::prefix()?;
    let mut next = Instant::now();
    loop {
        if Instant::now() >= next {
            next = Instant::now() + Duration::from_secs(1);
            if let Err(problem) = watch.look(&mut view) {
                watch.board.problem = Some(format!("{problem:#}"));
            }
        }
        let (width, height) = screen.size();
        screen.show(&view.draw(&watch.board, width, height))?;
        let wait = next.saturating_duration_since(Instant::now());
        for event in screen.events(wait)? {
            // A key reaches the list only when it has the keyboard.
            view.focused |= matches!(event, Event::Up | Event::Down | Event::Enter);
            let done = if event == Event::Key('m') && !view.main {
                let session = Session::open(project, true);
                session.and_then(|s| tmux(&["select-window", "-t", &s.target("0")]).map(|_| ()))
            } else {
                let act = view.on(event);
                act.map_or(Ok(()), |act| watch.act(act, &mut view))
            };
            if let Err(problem) = done {
                view.say(format!("{problem:#}"));
            }
        }
    }
}
