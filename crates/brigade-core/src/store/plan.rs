//! How tasks depend on each other, and what happens to rejected work.
use super::{audit, State, Store, Task};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Automatic corrections of one piece of work before the operator must decide.
pub const CORRECTIONS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Relation {
    /// QA of one developer task.
    Verifies,
    /// A new attempt that starts from the rejected commit.
    Corrects,
    /// A change that takes a merged task back.
    Undoes,
}
impl Relation {
    fn name(self) -> &'static str {
        match self {
            Self::Verifies => "verifies",
            Self::Corrects => "corrects",
            Self::Undoes => "undoes",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub relation: Relation,
    pub task: i64,
}
/// Why a queued task cannot start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    Later(String),
    /// The work it needs has ended without a result.
    Never(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Qa,
    Tests,
    Conflict,
}
impl Rejection {
    pub fn name(self) -> &'static str {
        match self {
            Self::Qa => "qa",
            Self::Tests => "tests",
            Self::Conflict => "conflict",
        }
    }
}

impl Store {
    pub fn link(&self, id: i64) -> Result<Option<Link>> {
        Ok(self
            .0
            .query_row(
                "SELECT relation,target FROM task_links WHERE task=?",
                [id],
                |r| Ok((r.get::<_, String>(0)?, r.get(1)?)),
            )
            .optional()?
            .and_then(|(relation, task)| {
                let relation = serde_json::from_value(relation.into()).ok()?;
                Some(Link { relation, task })
            }))
    }
    pub fn needs(&self, id: i64) -> Result<Vec<i64>> {
        let mut stmt = self
            .0
            .prepare("SELECT needs FROM task_deps WHERE task=? ORDER BY needs")?;
        let rows = stmt.query_map([id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// Tasks that point at `target`, oldest first.
    pub fn linked(&self, relation: Relation, target: i64) -> Result<Vec<Task>> {
        let mut stmt = self
            .0
            .prepare("SELECT task FROM task_links WHERE relation=? AND target=? ORDER BY task")?;
        let ids = stmt.query_map(params![relation.name(), target], |r| r.get(0))?;
        ids.map(|id| self.task(id?)).collect()
    }
    pub(super) fn attach(
        tx: &rusqlite::Transaction<'_>,
        id: i64,
        link: Option<Link>,
        after: &[i64],
    ) -> Result<()> {
        if let Some(link) = link {
            tx.execute(
                "INSERT INTO task_links(task,relation,target) VALUES(?,?,?)
                 ON CONFLICT(task) DO UPDATE SET relation=excluded.relation,target=excluded.target",
                params![id, link.relation.name(), link.task],
            )?;
        }
        for needs in after {
            ensure!(
                *needs < id
                    && tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?)",
                        [needs],
                        |r| r.get::<_, bool>(0)
                    )?,
                "task {needs} does not exist, so no task can wait for it"
            );
            tx.execute(
                "INSERT OR IGNORE INTO task_deps(task,needs) VALUES(?,?)",
                params![id, needs],
            )?;
        }
        Ok(())
    }
    /// A queued QA task of the same goal and agent that names no developer task yet.
    pub fn unassigned_review(&self, agent: &str, dev: i64) -> Result<Option<i64>> {
        Ok(self
            .0
            .query_row(
                &format!(
                    "{} SELECT id FROM tasks t WHERE t.id IN (SELECT id FROM goal) AND t.agent=?2
                     AND t.state='queued' AND NOT EXISTS (SELECT 1 FROM task_links l WHERE l.task=t.id)
                     ORDER BY id LIMIT 1",
                    super::usage::GOAL
                ),
                params![dev, agent],
                |r| r.get(0),
            )
            .optional()?)
    }
    /// Turn a queued task into a submission that Brigade built itself.
    pub fn built(&mut self, id: i64, base: &str, sha: &str, stamp: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        ensure!(
            tx.execute(
                "UPDATE tasks SET state='submitted',base=?,sha=? WHERE id=? AND state='queued'",
                params![base, sha, id],
            )? == 1,
            "task {id} is no longer queued"
        );
        tx.execute(
            "INSERT INTO target_baselines(task,stamp) VALUES(?,?)",
            params![id, stamp],
        )?;
        audit(
            &tx,
            id,
            "submitted",
            "built by Brigade from the target branch",
        )?;
        tx.commit()?;
        Ok(())
    }
    /// Point a queued QA task at another developer task.
    pub fn assign_review(&mut self, qa: i64, target: i64) -> Result<()> {
        let tx = self.0.transaction()?;
        let link = Link {
            relation: Relation::Verifies,
            task: target,
        };
        Self::attach(&tx, qa, Some(link), &[])?;
        audit(&tx, qa, "review.assigned", &target.to_string())?;
        tx.commit()?;
        Ok(())
    }
    /// The task that now stands for this work: the newest correction, or the task itself.
    pub fn current(&self, id: i64) -> Result<Task> {
        let mut task = self.task(id)?;
        while let Some(next) = self.linked(Relation::Corrects, task.id)?.pop() {
            task = next;
        }
        Ok(task)
    }
    /// How many corrections led to this task.
    pub fn attempts(&self, mut id: i64) -> Result<usize> {
        let mut count = 0;
        while let Some(link) = self.link(id)?.filter(|l| l.relation == Relation::Corrects) {
            id = link.task;
            count += 1;
        }
        Ok(count)
    }
    /// What a queued task waits for. QA results count only as a pass.
    pub fn waits_for(&self, t: &Task) -> Result<Option<Wait>> {
        let link = self.link(t.id)?;
        let verified = match link.filter(|l| l.relation == Relation::Verifies) {
            Some(link) => Some(self.current(link.task)?.id),
            None => None,
        };
        for id in self.needs(t.id)? {
            let work = self.current(id)?;
            // Planners write "QA after the developer". The merge needs this QA, so it cannot wait
            // for the merge. The submission is enough.
            if Some(work.id) == verified {
                continue;
            }
            let name = format!("task {} ({})", work.id, work.agent);
            match work.state {
                State::Merged if self.taken_back(work.id)? => {
                    return Ok(Some(Wait::Never(format!("{name} was taken back"))))
                }
                State::Merged => {}
                State::Done => match self.verdict(work.id)? {
                    None | Some(super::QaOutcome::Pass) => {}
                    Some(_) => return Ok(Some(Wait::Later(format!("a QA pass from {name}")))),
                },
                State::Canceled => return Ok(Some(Wait::Never(format!("{name} was canceled")))),
                _ => return Ok(Some(Wait::Later(name))),
            }
        }
        if let Some(id) = verified {
            let work = self.task(id)?;
            let name = format!("task {} ({})", work.id, work.agent);
            return Ok(match work.state {
                State::Submitted | State::Merged => None,
                State::Canceled => Some(Wait::Never(format!("{name} was canceled"))),
                _ => Some(Wait::Later(name)),
            });
        }
        Ok(None)
    }
    fn taken_back(&self, id: i64) -> Result<bool> {
        let undone = self.linked(Relation::Undoes, id)?;
        Ok(undone.iter().any(|t| t.state == State::Merged))
    }
    /// Tasks that wait for each other and include `start`. A submission waits for its QA.
    pub fn circle(&self, start: i64) -> Result<Option<Vec<i64>>> {
        let next = |id: i64| -> Result<Vec<i64>> {
            let t = self.task(id)?;
            Ok(match t.state {
                State::Queued => {
                    let verified = self.link(id)?.filter(|l| l.relation == Relation::Verifies);
                    let verified = verified.map(|l| l.task);
                    let needs = self.needs(id)?.into_iter().filter(|n| Some(*n) != verified);
                    needs
                        .map(|n| Ok(self.current(n)?.id))
                        .collect::<Result<_>>()?
                }
                State::Submitted => {
                    let qa = self.linked(Relation::Verifies, id)?.into_iter();
                    qa.filter(|q| q.state == State::Queued)
                        .map(|q| q.id)
                        .collect()
                }
                _ => Vec::new(),
            })
        };
        let mut paths = vec![vec![start]];
        while let Some(path) = paths.pop() {
            for id in next(*path.last().context("empty path")?)? {
                if id == start {
                    return Ok(Some(path));
                }
                if !path.contains(&id) && path.len() < 32 {
                    paths.push([path.as_slice(), &[id]].concat());
                }
            }
        }
        Ok(None)
    }
    /// Archive the last run of a failed task, so that the same task can start again.
    /// `evidence` tells if the failure says something about its model.
    pub fn requeue(&mut self, id: i64, reason: &str, evidence: bool) -> Result<()> {
        let tx = self.0.transaction()?;
        ensure!(
            tx.execute(
                "UPDATE tasks SET state='queued' WHERE id=? AND state='failed'",
                [id]
            )? == 1,
            "only failed work can be tried again"
        );
        tx.execute(
            "INSERT INTO past_runs(task,driver,route,difficulty,started,ended,nano_aiu,reason,passed)
             SELECT r.task,r.driver,r.route,d.difficulty,r.started,r.ended,coalesce(u.nano_aiu,0),?2,
               CASE WHEN ?3 AND EXISTS (SELECT 1 FROM events e WHERE e.task=r.task AND e.kind='run.ready') THEN 0 END
             FROM runs r LEFT JOIN route_decisions d ON d.task=r.task LEFT JOIN run_usage u ON u.task=r.task
             WHERE r.task=?1",
            params![id, reason, evidence],
        )?;
        for table in [
            "route_feedback",
            "run_exclusions",
            "route_decisions",
            "run_usage",
            "runs",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE task=?"), [id])?;
        }
        audit(&tx, id, "requeued", reason)?;
        tx.commit()?;
        Ok(())
    }
    /// How many earlier runs a task had.
    pub fn restarts(&self, id: i64) -> Result<usize> {
        let count: i64 =
            self.0
                .query_row("SELECT count(*) FROM past_runs WHERE task=?", [id], |r| {
                    r.get(0)
                })?;
        Ok(count as usize)
    }
    /// The last reason in the audit trail why a task stopped.
    pub fn failure(&self, id: i64) -> Result<String> {
        let reason = self
            .0
            .query_row(
                "SELECT detail FROM events WHERE task=? AND kind IN ('failed','run.ended') ORDER BY kind='failed' DESC,id DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(reason.unwrap_or_else(|| "it ended without a result".into()))
    }
    pub fn verdict(&self, qa: i64) -> Result<Option<super::QaOutcome>> {
        let outcome: Option<String> = self
            .0
            .query_row("SELECT outcome FROM qa_verdicts WHERE qa=?", [qa], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(outcome.as_deref().and_then(super::QaOutcome::parse))
    }
    /// Close a submission that cannot merge, with the reason.
    pub fn reject(&mut self, id: i64, why: Rejection, detail: &str) -> Result<()> {
        self.change(
            id,
            &[State::Submitted],
            State::Rejected,
            &json!({"why":why.name(),"detail":detail}).to_string(),
            None,
        )
    }
    /// Why a rejected task was rejected.
    pub fn rejection(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row(
                "SELECT detail FROM events WHERE task=? AND kind='rejected' ORDER BY id DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?)
    }
    /// Give a rejected submission another chance, for example after QA used a broken tool.
    pub fn reopen(&mut self, id: i64) -> Result<()> {
        self.change(
            id,
            &[State::Rejected],
            State::Submitted,
            "reopened by the operator for a new QA check",
            None,
        )
    }
    /// Record that a submission now starts from a newer commit of its target branch.
    pub fn moved(
        &mut self,
        id: i64,
        base: &str,
        sha: &str,
        stamp: &str,
        shared: &[String],
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        let (old_base, old): (String, String) = tx
            .query_row(
                "SELECT base,sha FROM tasks WHERE id=? AND state='submitted'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .context("only a submitted change can move")?;
        tx.execute(
            "UPDATE tasks SET base=?,sha=? WHERE id=?",
            params![base, sha, id],
        )?;
        tx.execute(
            "INSERT INTO target_baselines(task,stamp) VALUES(?,?)
             ON CONFLICT(task) DO UPDATE SET stamp=excluded.stamp",
            params![id, stamp],
        )?;
        tx.execute(
            "INSERT INTO moves(task,old_base,old_sha,new_sha,shared) VALUES(?,?,?,?,?)",
            params![id, old_base, old, sha, !shared.is_empty()],
        )?;
        let detail = json!({"base":base,"from":old,"to":sha,"shared_files":shared});
        audit(&tx, id, "change.moved", &detail.to_string())?;
        tx.commit()?;
        Ok(())
    }
    /// Where an earlier commit of a submission started, before the submission moved.
    pub fn earlier_base(&self, id: i64, sha: &str) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row(
                "SELECT old_base FROM moves WHERE task=? AND old_sha=?",
                params![id, sha],
                |r| r.get(0),
            )
            .optional()?)
    }
    /// Commits whose QA result is valid for this submission. A move keeps the result if both sides
    /// changed different files.
    pub fn judged(&self, t: &Task) -> Result<Vec<String>> {
        let mut valid: Vec<_> = t.sha.iter().cloned().collect();
        let mut stmt = self
            .0
            .prepare("SELECT old_sha,new_sha,shared FROM moves WHERE task=? ORDER BY id DESC")?;
        let moves = stmt.query_map([t.id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })?;
        for step in moves {
            let (old, new, shared) = step?;
            if shared || valid.last() != Some(&new) {
                break;
            }
            valid.push(old);
        }
        Ok(valid)
    }
    /// The files that a submission changes. They decide who must judge it.
    pub fn set_files(&mut self, id: i64, files: &[String]) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute("DELETE FROM task_files WHERE task=?", [id])?;
        for path in files {
            tx.execute(
                "INSERT INTO task_files(task,path) VALUES(?,?)",
                params![id, path],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn files(&self, id: i64) -> Result<Vec<String>> {
        let mut stmt = self
            .0
            .prepare("SELECT path FROM task_files WHERE task=? ORDER BY path")?;
        let rows = stmt.query_map([id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// The merged task and the rule that started a planning task.
    pub fn trigger(&self, id: i64) -> Result<Option<(i64, String)>> {
        Ok(self
            .0
            .query_row(
                "SELECT source,rule FROM trigger_firings WHERE child=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }
    pub fn finish_step(&self, id: i64, step: &str, note: &str) -> Result<()> {
        ensure!(
            !note.trim().is_empty() && note.len() <= 1024,
            "say in up to 1024 bytes what you did and what you saw"
        );
        self.0.execute(
            "INSERT INTO task_steps(task,step,note) VALUES(?,?,?)
             ON CONFLICT(task,step) DO UPDATE SET note=excluded.note",
            params![id, step, note],
        )?;
        self.event(id, "step.done", &format!("{step}: {note}"))
    }
    pub fn finished_steps(&self, id: i64) -> Result<Vec<String>> {
        let mut stmt = self.0.prepare("SELECT step FROM task_steps WHERE task=?")?;
        let rows = stmt.query_map([id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn propose_team(&self, id: i64, change: &str, reason: &str) -> Result<i64> {
        self.0.execute(
            "INSERT INTO team_proposals(task,change,reason) VALUES(?,?,?)",
            params![id, change, reason],
        )?;
        Ok(self.0.last_insert_rowid())
    }
    /// Open team proposals, newest first: ID, change and reason.
    pub fn team_proposals(&self) -> Result<Vec<(i64, String, String)>> {
        let mut stmt = self.0.prepare(
            "SELECT id,change,reason FROM team_proposals WHERE accepted=0 ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn team_accepted(&self, id: i64) -> Result<()> {
        self.0
            .execute("UPDATE team_proposals SET accepted=1 WHERE id=?", [id])?;
        Ok(())
    }
    /// The automatic test run passed on this exact commit.
    pub fn tests_passed(&self, t: &Task) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE task=? AND kind='tests.passed' AND detail=?)",
            params![t.id, t.sha],
            |r| r.get(0),
        )?)
    }
    /// Shell commands and results of a run, as the harness reported them. The agent cannot edit them.
    pub fn record_command(&self, id: i64, command: &str, result: &str) -> Result<()> {
        self.0.execute(
            "INSERT INTO run_commands(task,command,result) SELECT ?1,?2,?3
             WHERE (SELECT count(*) FROM run_commands WHERE task=?1) < 1000",
            params![id, command, result],
        )?;
        Ok(())
    }
    pub fn commands(&self, id: i64) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .0
            .prepare("SELECT command,result FROM run_commands WHERE task=? ORDER BY id")?;
        let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
