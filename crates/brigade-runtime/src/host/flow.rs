//! What happens to a change between its submission and its merge: tests, QA, corrections, and
//! moves to a newer commit of the target branch. The operator still approves every merge.
use super::{gate, start, Host};
use anyhow::{ensure, Context, Result};
use brigade_core::{
    config::{Autostart, Profile, QaPolicy, Role},
    git::{self, Change, Moved},
    store::{Card, Link, NewTask, QaOutcome, Rejection, Relation, State, Task, Wait, CORRECTIONS},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Work that Brigade does by itself. Each job runs in its own thread.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Job {
    Start(i64),
    Test(i64),
    Move(i64),
}
/// An automatic step that failed for a reason outside the change. It is tried again later.
pub(super) struct Held {
    until: Instant,
    why: String,
}
const TESTS_AT_ONCE: usize = 2;

fn short(text: &str, limit: usize) -> &str {
    let end = text.char_indices().nth(limit).map_or(text.len(), |c| c.0);
    &text[..end]
}
impl Host {
    fn policy(&self, t: &Task) -> QaPolicy {
        let repo = t.repo.as_ref().and_then(|r| self.cfg.repos.get(r));
        repo.map_or(QaPolicy::Off, |r| r.qa)
    }
    pub(super) fn automatic(&self) -> bool {
        self.cfg.autostart != Autostart::Off && !self.paused
    }
    /// Why a submission may not merge yet, if QA has not passed this exact commit.
    pub(super) fn qa_refusal(&self, t: &Task) -> Result<Option<String>> {
        let repo = t.repo.as_deref().context("not a coding task")?;
        let files = self.db.files(t.id)?;
        let required = self.cfg.reviewers(repo, &files);
        if self.policy(t) != QaPolicy::BeforeMerge || required.is_empty() {
            return Ok(None);
        }
        Ok(self
            .db
            .approval(t, &required)
            .err()
            .map(|e| format!("{e:#}")))
    }
    /// The head of a target branch. Read it again after a merge, or after some seconds.
    fn head(&mut self, repo: &str) -> Result<String> {
        if let Some((sha, at)) = self.heads.get(repo) {
            if at.elapsed() < Duration::from_secs(10) {
                return Ok(sha.clone());
            }
        }
        let spec = &self.cfg.repos[repo];
        let sha = git::base(&self.ws.root.join(&spec.path), &spec.branch)?;
        self.heads
            .insert(repo.into(), (sha.clone(), Instant::now()));
        Ok(sha)
    }
    /// What a queued task waits for, including the automatic tests of the change it verifies.
    fn wait(&self, t: &Task) -> Result<Option<Wait>> {
        if let Some(wait) = self.db.waits_for(t)? {
            return Ok(Some(wait));
        }
        let link = self.db.link(t.id)?;
        if let Some(link) = link.filter(|l| l.relation == Relation::Verifies && self.automatic()) {
            let dev = self.db.current(link.task)?;
            let tested = t
                .repo
                .as_ref()
                .is_none_or(|r| self.cfg.repos[r].gate.is_empty())
                || dev.state == State::Merged
                || self.db.tests_passed(&dev)?;
            if !tested {
                return Ok(Some(Wait::Later(format!("the tests of task {}", dev.id))));
            }
        }
        Ok(None)
    }
    /// Why a queued task may not start now.
    pub(super) fn not_ready(&self, t: &Task) -> Result<Option<String>> {
        Ok(self.wait(t)?.map(|w| match w {
            Wait::Later(what) => format!("task {} waits for {what}", t.id),
            Wait::Never(why) => format!("task {} can never start: {why}", t.id),
        }))
    }
    pub(crate) fn jobs(&mut self) -> Result<Vec<Job>> {
        if self.closing || !self.automatic() || self.next_jobs > Instant::now() {
            return Ok(Vec::new());
        }
        self.next_jobs = Instant::now() + Duration::from_secs(1);
        self.held.retain(|_, h| h.until > Instant::now());
        let mut jobs = Vec::new();
        for t in self.db.open_tasks()? {
            let busy = self.held.contains_key(&t.id)
                || self.sessions.contains_key(&t.id)
                || self.checking.contains(&t.id)
                || self.gates.contains_key(&t.id)
                || self.starting.contains(&t.id);
            if busy {
                continue;
            }
            match t.state {
                State::Submitted => {
                    let Some(repo) = t.repo.clone() else { continue };
                    if Some(self.head(&repo)?) != t.base {
                        self.checking.insert(t.id);
                        jobs.push(Job::Move(t.id));
                    } else if !self.cfg.repos[&repo].gate.is_empty() && !self.db.tests_passed(&t)? {
                        if self.checking.len() < TESTS_AT_ONCE {
                            self.checking.insert(t.id);
                            jobs.push(Job::Test(t.id));
                        }
                    } else {
                        self.plan_reviews(&t)?;
                    }
                }
                State::Queued => {
                    let ours = self.starts_itself(&t)?;
                    match self.wait(&t)? {
                        Some(Wait::Never(why)) => {
                            self.cancel(t.id, &format!("no longer needed: {why}"))?;
                        }
                        None if ours && self.has_room(&t)? => {
                            self.starting.insert(t.id);
                            jobs.push(Job::Start(t.id));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Ok(jobs)
    }
    fn starts_itself(&self, t: &Task) -> Result<bool> {
        let relation = self.db.link(t.id)?.map(|l| l.relation);
        // The operator chose the merge rules, so their plans start too.
        Ok(self.automatic()
            && (self.cfg.autostart == Autostart::All
                || matches!(relation, Some(Relation::Verifies | Relation::Corrects))
                || self.restart.contains(&t.id)
                || self.db.trigger(t.id)?.is_some()))
    }
    /// One session for each agent, and `max_runs` in total.
    fn has_room(&self, t: &Task) -> Result<bool> {
        let used: Vec<i64> = self
            .sessions
            .keys()
            .chain(&self.preparing)
            .chain(&self.starting)
            .copied()
            .collect();
        for id in &used {
            if self.db.task(*id)?.agent == t.agent {
                return Ok(false);
            }
        }
        Ok(used.len() < self.cfg.max_runs)
    }
    /// Make sure that every required QA agent has a task for this submission.
    pub(super) fn plan_reviews(&mut self, dev: &Task) -> Result<()> {
        if self.policy(dev) != QaPolicy::BeforeMerge {
            return Ok(());
        }
        let repo = dev.repo.as_deref().context("not a coding task")?;
        let files = self.db.files(dev.id)?;
        let required = self.cfg.reviewers(repo, &files);
        let judged = self.db.reviews(dev, &required)?;
        let given = self.db.linked(Relation::Verifies, dev.id)?;
        let mut missing = Vec::new();
        for agent in required {
            let mut mine = given.iter().filter(|q| q.agent == agent);
            let open = mine
                .clone()
                .any(|q| matches!(q.state, State::Queued | State::Preparing | State::Running));
            // A QA run that ended without a verdict gets one more try.
            let silent = mine.try_fold(0, |n, q| -> Result<_> {
                let ended = matches!(q.state, State::Done | State::Failed);
                Ok(n + usize::from(ended && self.db.verdict(q.id)?.is_none()))
            })?;
            if !open && silent < 2 && !judged.iter().any(|r| r.agent == agent) {
                missing.push(agent.to_owned());
            }
        }
        for agent in missing {
            // The planner may have prepared a QA task for this work without naming it.
            let planned = self.db.unassigned_review(&agent, dev.id)?;
            let qa = if let Some(qa) = planned {
                self.db.assign_review(qa, dev.id)?;
                qa
            } else {
                let first = dev.title.lines().next().unwrap_or_default();
                let title = format!(
                    "Check task {} before it merges: {}",
                    dev.id,
                    short(first, 160)
                );
                let link = Link {
                    relation: Relation::Verifies,
                    task: dev.id,
                };
                let a = self.cfg.agents[&agent].clone();
                let profile = brigade_core::selection::assess(&a.role, &dev.title, &dev.scope).0;
                self.db.create(NewTask {
                    parent: Some(dev.id),
                    agent: &agent,
                    member: &a,
                    title: &title,
                    scope: ".",
                    profile,
                    link: Some(link),
                    after: &[],
                })?
            };
            self.db
                .event(dev.id, "review.planned", &format!("task {qa} ({agent})"))?;
        }
        Ok(())
    }
    /// Close a submission that cannot merge, and give the same developer a correction task.
    pub(super) fn reject(&mut self, t: &Task, why: Rejection, evidence: &str) -> Result<()> {
        self.db.reject(t.id, why, evidence)?;
        self.reviews.remove(&t.id);
        let attempts = self.db.attempts(t.id)?;
        if attempts >= CORRECTIONS {
            let note =
                format!("{CORRECTIONS} corrections were not enough; the operator must decide");
            return self.db.event(t.id, "correction.limit", &note);
        }
        let mut first = t.clone();
        while let Some(link) = self
            .db
            .link(first.id)?
            .filter(|l| l.relation == Relation::Corrects)
        {
            first = self.db.task(link.task)?;
        }
        let reason = match why {
            Rejection::Qa => "Independent QA rejected it",
            Rejection::Tests => "The test command failed",
            Rejection::Conflict => "It conflicts with newer work on the target branch",
        };
        let title = format!(
            "Correct task {} (attempt {} of {CORRECTIONS}). {reason}.\n\nWhat went wrong:\n{}\n\nFind the cause, correct it, and add a test that fails without your correction. Keep the parts that are right.\n\nOriginal task:\n{}",
            t.id,
            attempts + 1,
            short(evidence, 3000),
            short(&first.title, 4000),
        );
        // The second attempt gets more capability, because the first one was not enough.
        let profile = if attempts + 1 == CORRECTIONS {
            Profile::Deep
        } else {
            t.profile
        };
        let link = Link {
            relation: Relation::Corrects,
            task: t.id,
        };
        let agent = self.cfg.agents[&t.agent].clone();
        let id = self.db.create(NewTask {
            parent: Some(t.id),
            agent: &t.agent,
            member: &agent,
            title: &title,
            scope: &t.scope,
            profile,
            link: Some(link),
            after: &[],
        })?;
        for qa in self.db.linked(Relation::Verifies, t.id)? {
            if qa.state == State::Queued {
                self.db.assign_review(qa.id, id)?;
            }
        }
        self.db
            .event(t.id, "correction.planned", &format!("task {id}"))
    }
    /// Describe a task for the operator: its stage, and what only the operator can do.
    pub(super) fn describe(&self, card: &mut Card) -> Result<()> {
        let t = &card.task;
        let mut needs = None;
        let stage = match t.state {
            State::Queued => match self.wait(t)? {
                Some(Wait::Later(what)) => Some(format!("waits for {what}")),
                Some(Wait::Never(why)) => Some(format!("cannot start: {why}")),
                None => {
                    if !self.starts_itself(t)? {
                        needs = Some(format!("start it: `brigade start {}`", t.id));
                    }
                    Some("ready to start".into())
                }
            },
            State::Failed => {
                let why = self.db.failure(t.id)?;
                needs = Some(format!(
                    "it failed: {}; run `brigade retry {}` to continue, or `brigade cancel {} --reason ...`",
                    short(&why, 200),
                    t.id,
                    t.id
                ));
                Some("failed".into())
            }
            State::Submitted if self.gates.contains_key(&t.id) => Some("running the tests".into()),
            State::Submitted => {
                let repo = t.repo.as_deref().unwrap_or_default();
                let files = self.db.files(t.id)?;
                let required = self.cfg.reviewers(repo, &files);
                let reviews = self.db.reviews(t, &required)?;
                let blocked = reviews.iter().find(|r| r.outcome == QaOutcome::Blocked);
                if self.cfg.repos.get(repo).is_some_and(|r| r.gate.is_empty()) {
                    needs = Some(format!(
                        "set a test command: `brigade config gate {repo} -- <command>`"
                    ));
                    Some("has no test command".into())
                } else if self.automatic() && !self.db.tests_passed(t)? {
                    Some("waits for its tests".into())
                } else if let Some(r) = blocked.filter(|_| self.policy(t) == QaPolicy::BeforeMerge)
                {
                    needs = Some(format!(
                        "QA is blocked: {}. Correct the cause, then run `brigade retest {}`",
                        short(&r.evidence, 300),
                        t.id
                    ));
                    Some("QA is blocked".into())
                } else if let Some(why) = self.qa_refusal(t)? {
                    let silent =
                        self.db.linked(Relation::Verifies, t.id)?.iter().all(|q| {
                            matches!(q.state, State::Done | State::Failed | State::Canceled)
                        });
                    if silent && self.automatic() {
                        needs = Some(format!("{why}; run `brigade retest {}`", t.id));
                    }
                    Some("in QA".into())
                } else {
                    needs = Some(format!("approve the merge: `brigade review {}`", t.id));
                    Some("ready to merge".into())
                }
            }
            State::Rejected => {
                let next = self.db.linked(Relation::Corrects, t.id)?.pop();
                if next.is_none() {
                    needs = Some(format!("decide about rejected work: read `brigade events {}`, then `brigade retest {}` or `brigade add`", t.id, t.id));
                }
                Some(next.map_or("rejected".into(), |n| format!("corrected by task {}", n.id)))
            }
            _ => None,
        };
        if matches!(t.state, State::Queued | State::Submitted) {
            if let Some(circle) = self.db.circle(t.id)? {
                needs = Some(format!(
                    "tasks {circle:?} wait for each other; cancel one of them"
                ));
            }
        }
        if let Some(held) = self.held.get(&t.id) {
            needs = Some(held.why.clone());
        }
        if let Some(ask) = self.attention.get(&t.id) {
            needs = Some(ask.text.clone());
        }
        (card.stage, card.needs_you) = (stage, needs);
        Ok(())
    }
    /// Ask QA again about a submission, for example after a test tool was corrected.
    pub(super) fn retest(&mut self, id: i64) -> Result<i64> {
        let t = self.db.task(id)?;
        if t.state == State::Rejected {
            for next in self.db.linked(Relation::Corrects, id)? {
                ensure!(
                    next.state == State::Queued,
                    "task {} already corrects this work",
                    next.id
                );
                self.cancel(
                    next.id,
                    "the operator asked QA to check the original work again",
                )?;
            }
            self.db.reopen(id)?;
        }
        let t = self.db.task(id)?;
        ensure!(
            matches!(t.state, State::Submitted | State::Merged),
            "only submitted or merged work can be checked again"
        );
        let repo = t.repo.clone().context("not a coding task")?;
        let files = self.db.files(id)?;
        let required = self.cfg.reviewers(&repo, &files);
        let passed: Vec<_> = self
            .db
            .reviews(&t, &required)?
            .into_iter()
            .filter(|r| r.outcome == QaOutcome::Pass && r.finished)
            .map(|r| r.agent)
            .collect();
        // Do not pay again for a pass, unless every reviewer passed and the operator still asks.
        let all = passed.len() == required.len();
        let agents: Vec<String> = required
            .iter()
            .filter(|a| all || !passed.iter().any(|p| p == *a))
            .map(|s| (*s).to_owned())
            .collect();
        ensure!(!agents.is_empty(), "{repo} has no QA agent");
        let mut last = 0;
        for agent in agents {
            let a = self.cfg.agents[&agent].clone();
            let title = format!(
                "Check task {id} again. Earlier results stay on record; judge the commit yourself."
            );
            let link = Link {
                relation: Relation::Verifies,
                task: id,
            };
            last = self.db.create(NewTask {
                parent: Some(id),
                agent: &agent,
                member: &a,
                title: &title,
                scope: ".",
                profile: Profile::Deep,
                link: Some(link),
                after: &[],
            })?;
        }
        Ok(last)
    }
    /// Tell an agent what its checkout contains and what other tasks it depends on.
    /// `full` adds long material, such as a patch, that an agent needs only one time.
    pub(super) fn context(&self, t: &Task, full: bool) -> Result<String> {
        let again = self.db.restarts(t.id)? > 0;
        let writes = self.cfg.agents[&t.agent].role == Role::Developer;
        let note = if again && writes {
            "An earlier session of this task ended before it submitted. Its files and commits are still in your checkout. Look at `git status` and `git log` first, and continue from there.\n"
        } else {
            ""
        };
        Ok(format!("{note}{}", self.purpose(t, full)?))
    }
    fn purpose(&self, t: &Task, full: bool) -> Result<String> {
        if let Some((source, _)) = self.db.trigger(t.id)? {
            let work = self.db.task(source)?;
            let repo = work.repo.as_deref().context("not a coding task")?;
            let folder = self.ws.run_dir(t.id).join("source").join(repo);
            let mut text = format!(
                "This plan follows task {source}, which was merged in {repo}. A read-only copy of {repo} after that merge is in {}.\n",
                folder.display()
            );
            if full {
                let path = self.ws.root.join(&self.cfg.repos[repo].path);
                let span = (work.base.as_deref(), work.sha.as_deref());
                let (base, sha) = (
                    span.0.context("missing base")?,
                    span.1.context("missing commit")?,
                );
                let patch = git::published_patch(&path, base, sha, 20_000)?;
                text.push_str(&format!("The merged change:\n```diff\n{patch}\n```\n"));
            }
            return Ok(text);
        }
        let Some(link) = self.db.link(t.id)? else {
            return Ok(String::new());
        };
        let work = self.db.task(link.task)?;
        Ok(match link.relation {
            Relation::Verifies => {
                let dev = self.db.current(link.task)?;
                let (base, sha) = (dev.base.as_deref().unwrap_or("?"), dev.sha.as_deref().unwrap_or("?"));
                let when = if dev.state == State::Merged { "after its merge" } else { "before it can merge" };
                format!(
                    "You check task {} of {} {when}. Your checkout is its exact commit {sha}. See the change with `git diff {base} {sha}`. Brigade already ran the repository's test command on it, so look for what those tests miss: compare the change with the brief and the project's documents, and run your own tests of the risky parts. Record qa_verdict before task_submit. A fail returns the work to the developer and costs another round, so use it only if a stated requirement is not met, or if a person who uses this product normally can get a wrong or harmful result. Do not fail for extreme inputs that no real use has, for style, or for problems that this change did not cause or need to solve; describe them in the evidence of a pass. For a fail, give the exact steps, the expected result and the actual result. Use blocked only if you cannot test.\n\nThe developer's brief:\n{}\n",
                    dev.id, dev.agent, short(&dev.title, 5000)
                )
            }
            Relation::Corrects if self.db.rejection(work.id)?.is_some_and(|r| r.contains("\"conflict\"")) => {
                "Your checkout is the current target branch. Your earlier commits are at the ref `refs/brigade/previous`. Apply them, for example with `git cherry-pick`, and resolve the conflicts so that both changes keep working.\n".into()
            }
            Relation::Corrects => "Your checkout contains the rejected commit. Continue from it.\n".into(),
            Relation::Undoes => String::new(),
        })
    }
}

/// The snapshot of an earlier commit of a submission that moved.
pub(super) fn earlier(store: &Path, sha: &str) -> PathBuf {
    store.with_extension(short(sha, 12))
}
/// Replay a submission on the current head of its target branch.
fn move_change(shared: &Arc<Mutex<Host>>, id: i64) -> Result<()> {
    let (t, target, branch, store) = {
        let h = shared.lock().expect("host lock");
        let t = h.db.task(id)?;
        let repo = &h.cfg.repos[t.repo.as_ref().context("not a coding task")?];
        (
            t,
            h.ws.root.join(&repo.path),
            repo.branch.clone(),
            h.ws.review_store(id),
        )
    };
    let next = store.with_extension("next");
    if next.exists() {
        fs::remove_dir_all(&next)?;
    }
    let change = Change {
        store: &store,
        base: t.base.as_deref().context("missing base")?,
        sha: t.sha.as_deref().context("missing commit")?,
        scope: &t.scope,
    };
    let moved = git::restack(change, &target, &branch, &next)?;
    let mut h = shared.lock().expect("host lock");
    let now = h.db.task(id)?;
    if now.state != State::Submitted || now.sha != t.sha {
        return Ok(());
    }
    match moved {
        Moved::Clean {
            base,
            sha,
            stamp,
            shared,
        } => {
            // QA may still test the earlier commit, so its snapshot stays.
            fs::rename(&store, earlier(&store, change.sha))?;
            fs::rename(&next, &store)?;
            h.db.moved(id, &base, &sha, &stamp, &shared)?;
            h.reviews.remove(&id);
            let now = h.db.task(id)?;
            h.plan_reviews(&now)
        }
        Moved::Conflict { files, .. } => {
            let detail = format!("Both changed: {}", files.join(", "));
            h.reject(&t, Rejection::Conflict, &detail)
        }
    }
}
/// Move one change now, for an operator without automatic work.
pub(super) fn update(shared: &Arc<Mutex<Host>>, id: i64) -> Result<Task> {
    {
        let mut h = shared.lock().expect("host lock");
        h.candidate(id)?;
        ensure!(
            h.checking.insert(id),
            "this task is busy; try again shortly"
        );
    }
    let result = move_change(shared, id);
    let mut h = shared.lock().expect("host lock");
    h.checking.remove(&id);
    result?;
    h.db.task(id)
}
/// Create a submission that takes a merged change back. It needs the same tests, QA and approval.
pub(super) fn undo(shared: &Arc<Mutex<Host>>, id: i64) -> Result<i64> {
    let (new, t, target, branch, store) = {
        let mut h = shared.lock().expect("host lock");
        let t = h.db.task(id)?;
        ensure!(t.state == State::Merged, "only a merged task can be undone");
        let first = t.title.lines().next().unwrap_or_default();
        let title = format!("Undo task {id}: {}", short(first, 200));
        let link = Link {
            relation: Relation::Undoes,
            task: id,
        };
        let agent = h
            .cfg
            .agents
            .get(&t.agent)
            .cloned()
            .context("the developer of this task is no longer configured")?;
        let new = h.db.create(NewTask {
            parent: Some(id),
            agent: &t.agent,
            member: &agent,
            title: &title,
            scope: &t.scope,
            profile: t.profile,
            link: Some(link),
            after: &[],
        })?;
        // Nothing starts this task: Brigade builds its commit now.
        h.checking.insert(new);
        let repo = &h.cfg.repos[t.repo.as_ref().context("not a coding task")?];
        (
            new,
            t,
            h.ws.root.join(&repo.path),
            repo.branch.clone(),
            h.ws.review_store(new),
        )
    };
    let span = (
        t.base.as_deref().unwrap_or_default(),
        t.sha.as_deref().unwrap_or_default(),
    );
    let message = format!("Undo task {id}\n\nThis takes back commit {}.", span.1);
    let built = git::revert(&target, &branch, span, &message, &store);
    let files = shared.lock().expect("host lock").db.files(id)?;
    let mut h = shared.lock().expect("host lock");
    h.checking.remove(&new);
    let failed = match built {
        Ok(Moved::Clean {
            base, sha, stamp, ..
        }) => {
            h.db.built(new, &base, &sha, &stamp)?;
            h.db.set_files(new, &files)?;
            let t = h.db.task(new)?;
            h.plan_reviews(&t)?;
            return Ok(new);
        }
        Ok(Moved::Conflict { files, .. }) => format!(
            "later work changed the same lines in {}; create a developer task instead",
            files.join(", ")
        ),
        Err(e) => format!("{e:#}"),
    };
    h.cancel(new, &failed)?;
    anyhow::bail!("cannot undo task {id}: {failed}")
}
/// Run one automatic step. A failure outside the change pauses the task for a minute.
pub(crate) fn work(shared: &Arc<Mutex<Host>>, job: Job) {
    let (id, result) = match job {
        Job::Start(id) => {
            let h = shared.lock().expect("host lock");
            (id, start(shared, h, id).map(|_| ()))
        }
        Job::Test(id) => (id, gate::test(shared, id)),
        Job::Move(id) => (id, move_change(shared, id)),
    };
    let mut h = shared.lock().expect("host lock");
    match job {
        Job::Start(_) => h.starting.remove(&id),
        Job::Test(_) | Job::Move(_) => h.checking.remove(&id),
    };
    if let Err(e) = result {
        let why = format!("{e:#}");
        if let Err(log) = h.db.event(id, "automation.paused", &why) {
            eprintln!("record a paused step of task {id}: {log:#}");
        }
        h.held.insert(
            id,
            Held {
                until: Instant::now() + Duration::from_secs(60),
                why,
            },
        );
    }
}
