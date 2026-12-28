//! Independent verdicts, release readiness, and what the selector learns from them.
use super::{audit, QaOutcome, State, Store, Task};
use crate::{config::Profile, selection::Outcomes};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The operator's judgment of one finished model run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Feedback {
    Pass,
    Fail,
    /// Not evidence about the model, for example an expired login.
    Ignore,
}

impl Store {
    /// `reviewed` means that QA judges this agent's work, so a merge alone proves nothing.
    pub fn model_history(
        &self,
        t: &Task,
        driver: &str,
        difficulty: Profile,
        reviewed: bool,
    ) -> Result<BTreeMap<String, Outcomes>> {
        // Count each assessed task once, not every gate attempt or post-submit process exit.
        let mut stmt = self.0.prepare(
            "WITH samples AS (
            SELECT t.id,r.ended,json_extract(r.route,'$.model') AS model,
              coalesce(f.passed,
                (SELECT v.outcome='pass' FROM qa_verdicts v
                   JOIN events e ON e.task=v.qa AND e.kind='qa.verdict'
                   WHERE v.source=t.id AND v.outcome!='blocked' ORDER BY e.id DESC LIMIT 1),
                CASE WHEN t.state='merged' AND NOT ?5 THEN 1
                WHEN t.state IN ('submitted','canceled') AND
                  (SELECT json_extract(e.detail,'$.code') FROM events e WHERE e.task=t.id
                   AND e.kind='gate.exit' ORDER BY e.id DESC LIMIT 1) != 0 THEN 0
                WHEN t.state='failed' AND EXISTS (SELECT 1 FROM events e WHERE e.task=t.id
                  AND e.kind='run.ended' AND e.detail GLOB 'exit code *')
                  AND EXISTS (SELECT 1 FROM events e WHERE e.task=t.id AND e.kind='run.ready')
                  AND NOT EXISTS (SELECT 1 FROM events e WHERE e.task=t.id AND e.kind='submitted')
                THEN 0 END) AS passed
            FROM tasks t JOIN runs r ON r.task=t.id
            LEFT JOIN route_decisions d ON d.task=t.id LEFT JOIN route_feedback f ON f.task=t.id
            WHERE t.agent=?1 AND t.repo IS ?2 AND r.driver=?3 AND r.ended IS NOT NULL
              AND coalesce(d.difficulty,t.profile)=?4
              AND NOT EXISTS (SELECT 1 FROM run_exclusions x WHERE x.task=t.id))
            SELECT model,passed FROM samples WHERE passed IS NOT NULL AND model!='auto'
            ORDER BY ended DESC,id DESC LIMIT 64",
        )?;
        let rows = stmt.query_map(
            params![
                t.agent,
                t.repo,
                driver,
                serde_json::to_string(&difficulty)?,
                reviewed
            ],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
        )?;
        let mut history = BTreeMap::new();
        for row in rows {
            let (name, passed) = row?;
            let outcome: &mut Outcomes = history.entry(name).or_default();
            if passed {
                outcome.passes += 1
            } else {
                outcome.failures += 1
            }
        }
        Ok(history)
    }
    pub fn route_feedback(&mut self, id: i64, feedback: Feedback) -> Result<()> {
        let tx = self.0.transaction()?;
        let eligible: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs r JOIN tasks t ON t.id=r.task
          WHERE r.task=? AND r.ended IS NOT NULL AND t.state IN ('merged','done','failed','canceled')
          AND json_extract(r.route,'$.model')!='auto')",
            [id],
            |r| r.get(0),
        )?;
        ensure!(
            eligible,
            "feedback requires a finished task with a recorded named model"
        );
        tx.execute("DELETE FROM route_feedback WHERE task=?", [id])?;
        tx.execute("DELETE FROM run_exclusions WHERE task=?", [id])?;
        if feedback == Feedback::Ignore {
            tx.execute("INSERT INTO run_exclusions(task) VALUES(?)", [id])?;
        } else {
            tx.execute(
                "INSERT INTO route_feedback(task,passed) VALUES(?,?)",
                params![id, feedback == Feedback::Pass],
            )?;
        }
        audit(
            &tx,
            id,
            "route.feedback",
            match feedback {
                Feedback::Pass => "pass",
                Feedback::Fail => "fail",
                Feedback::Ignore => "ignore",
            },
        )?;
        tx.commit()?;
        Ok(())
    }
    /// The host first verifies that the caller is a running QA agent with an unchanged checkout.
    /// A verdict is immutable; a new assessment requires a new independently dispatched QA task.
    pub fn qa_verdict(
        &mut self,
        qa: &Task,
        source: i64,
        sha: &str,
        outcome: QaOutcome,
        evidence: &str,
    ) -> Result<Value> {
        let dev = self.verdict_target(qa, source, sha)?;
        ensure!(
            !evidence.trim().is_empty() && evidence.len() <= 4096,
            "supply 1 to 4096 bytes of test evidence"
        );
        let tx = self.0.transaction()?;
        ensure!(
            tx.execute(
                "INSERT INTO qa_verdicts(qa,source,repo,sha,outcome,evidence)
            VALUES(?,?,?,?,?,?) ON CONFLICT(qa) DO NOTHING",
                params![qa.id, source, dev.repo, sha, outcome.name(), evidence]
            )? == 1,
            "QA task already recorded a verdict"
        );
        let record = json!({"qa":qa.id,"source":source,"repo":dev.repo,"sha":sha,"outcome":outcome.name(),"evidence":evidence});
        audit(&tx, qa.id, "qa.verdict", &record.to_string())?;
        tx.commit()?;
        Ok(record)
    }
    /// The developer task that a verdict may judge: the exact commit in this QA checkout.
    pub fn verdict_target(&self, qa: &Task, source: i64, sha: &str) -> Result<Task> {
        let dev = self.task(source)?;
        ensure!(
            dev.state == State::Merged
                && dev.repo.is_some()
                && dev.repo == qa.repo
                && dev.agent != qa.agent
                && dev.sha.as_deref() == Some(sha)
                && qa.base.as_deref() == Some(sha),
            "QA verdict must match a merged task in this repository and the QA checkout base"
        );
        Ok(dev)
    }
    pub fn release_evidence(
        &self,
        repo: &str,
        sha: &str,
        required: &BTreeSet<&str>,
    ) -> Result<Value> {
        ensure!(
            !required.is_empty(),
            "no required QA agent configured for {repo}"
        );
        let source: i64 = self
            .0
            .query_row(
                "SELECT id FROM tasks WHERE repo=? AND sha=? AND state='merged'
            ORDER BY id DESC LIMIT 1",
                params![repo, sha],
                |r| r.get(0),
            )
            .optional()?
            .context("not a Brigade-published commit for this repository")?;
        // The audit sequence gives the order of assessment. Task IDs only give the order of planning.
        let mut stmt = self.0.prepare(
            "SELECT t.agent,t.id,t.state,v.outcome,v.evidence FROM qa_verdicts v
            JOIN tasks t ON t.id=v.qa JOIN events e ON e.task=v.qa AND e.kind='qa.verdict'
            WHERE v.source=? AND v.repo=? AND v.sha=? ORDER BY e.id DESC",
        )?;
        let mut latest = BTreeMap::new();
        for row in stmt.query_map(params![source, repo, sha], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })? {
            let (agent, id, state, outcome, evidence) = row?;
            latest
                .entry(agent)
                .or_insert((id, state, outcome, evidence));
        }
        let mut approvals = Vec::new();
        for &agent in required {
            let (id, state, outcome, evidence) = latest
                .get(agent)
                .with_context(|| format!("missing QA verdict from {agent} for {sha}"))?;
            ensure!(
                state == "done" && outcome == "pass",
                "QA {agent} task {id} is {state} with verdict {outcome}; release denied"
            );
            approvals.push(json!({"agent":agent,"task":id,"outcome":outcome,"evidence":evidence}));
        }
        Ok(json!({"repo":repo,"commit":sha,"source_task":source,"qa":approvals,"ready":true}))
    }
}
