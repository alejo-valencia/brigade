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

/// One reviewer's result for a submission.
#[derive(Clone, Debug, Serialize)]
pub struct Review {
    pub agent: String,
    pub task: i64,
    pub outcome: QaOutcome,
    pub evidence: String,
    pub commit: String,
    pub finished: bool,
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
                WHEN t.state='rejected' THEN (SELECT CASE WHEN json_extract(e.detail,'$.why')!='conflict' THEN 0 END
                   FROM events e WHERE e.task=t.id AND e.kind='rejected' ORDER BY e.id DESC LIMIT 1)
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
            SELECT model,passed FROM (SELECT model,passed,ended,id FROM samples UNION ALL
              SELECT json_extract(p.route,'$.model'),p.passed,p.ended,p.task FROM past_runs p JOIN tasks t ON t.id=p.task
              WHERE t.agent=?1 AND t.repo IS ?2 AND p.driver=?3 AND p.difficulty=?4)
            WHERE passed IS NOT NULL AND model!='auto' ORDER BY ended DESC,id DESC LIMIT 64",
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
          WHERE r.task=? AND r.ended IS NOT NULL AND t.state IN ('merged','rejected','done','failed','canceled')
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
        // A submission can move to a newer base while QA tests it.
        let known = dev.sha.as_deref() == Some(sha)
            || self.0.query_row(
                "SELECT EXISTS(SELECT 1 FROM moves WHERE task=? AND old_sha=?)",
                params![source, sha],
                |r| r.get(0),
            )?;
        ensure!(
            matches!(
                dev.state,
                State::Submitted | State::Rejected | State::Publishing | State::Merged
            ) && dev.repo.is_some()
                && dev.repo == qa.repo
                && dev.agent != qa.agent
                && known
                && qa.base.as_deref() == Some(sha),
            "QA verdict must match a submitted or merged task in this repository and the commit in the QA checkout"
        );
        Ok(dev)
    }
    /// The most recent result of each required reviewer for a submission.
    pub fn reviews(&self, dev: &Task, required: &BTreeSet<&str>) -> Result<Vec<Review>> {
        let valid = self.judged(dev)?;
        // The audit sequence gives the order of assessment. Task IDs only give the order of planning.
        let mut stmt = self.0.prepare(
            "SELECT t.agent,t.id,t.state,v.outcome,v.evidence,v.sha FROM qa_verdicts v
            JOIN tasks t ON t.id=v.qa JOIN events e ON e.task=v.qa AND e.kind='qa.verdict'
            WHERE v.source=? ORDER BY e.id DESC",
        )?;
        let rows = stmt.query_map([dev.id], |r| {
            Ok(Review {
                agent: r.get(0)?,
                task: r.get(1)?,
                finished: r.get::<_, String>(2)? == "done",
                outcome: QaOutcome::parse(&r.get::<_, String>(3)?).unwrap_or(QaOutcome::Blocked),
                evidence: r.get(4)?,
                commit: r.get(5)?,
            })
        })?;
        let mut latest = BTreeMap::new();
        for review in rows {
            let review = review?;
            if required.contains(review.agent.as_str()) && valid.contains(&review.commit) {
                latest.entry(review.agent.clone()).or_insert(review);
            }
        }
        Ok(latest.into_values().collect())
    }
    /// Succeeds only if every required reviewer finished with a pass.
    pub fn approval(&self, dev: &Task, required: &BTreeSet<&str>) -> Result<Vec<Review>> {
        let reviews = self.reviews(dev, required)?;
        for &agent in required {
            let review = reviews
                .iter()
                .find(|r| r.agent == agent)
                .with_context(|| format!("missing QA verdict from {agent} for task {}", dev.id))?;
            ensure!(
                review.outcome == QaOutcome::Pass,
                "QA {agent} task {} has verdict {}",
                review.task,
                review.outcome.name()
            );
            ensure!(
                review.finished,
                "QA {agent} task {} has not finished",
                review.task
            );
        }
        Ok(reviews)
    }
    /// The merged task that published a commit.
    pub fn published(&self, repo: &str, sha: &str) -> Result<Task> {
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
        self.task(source)
    }
    pub fn release_evidence(&self, dev: &Task, required: &BTreeSet<&str>) -> Result<Value> {
        ensure!(
            !required.is_empty(),
            "no required QA agent configured for this repository"
        );
        let reviews = self.approval(dev, required).context("release denied")?;
        Ok(json!({"repo":dev.repo,"commit":dev.sha,"source_task":dev.id,"qa":reviews,"ready":true}))
    }
}
