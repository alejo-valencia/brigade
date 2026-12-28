//! What each run costs, and the messages that an agent has not read.
use super::Store;
use crate::selection::Past;
use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Running totals that the harness reports. 10^9 nano AIU are 1 AI credit (AIC).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Usage {
    pub nano_aiu: u64,
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub context_tokens: u64,
    pub context_size: u64,
    pub version: Option<String>,
}

pub(super) const GOAL: &str =
    "WITH RECURSIVE up(id,parent) AS (SELECT id,parent FROM tasks WHERE id=?1
      UNION ALL SELECT t.id,t.parent FROM tasks t JOIN up ON t.id=up.parent),
    goal(id) AS (SELECT id FROM up WHERE parent IS NULL
      UNION ALL SELECT t.id FROM tasks t JOIN goal ON t.parent=goal.id)";

fn credits(nano: i64) -> f64 {
    nano as f64 / 1e9
}
impl Store {
    /// Reports can arrive out of order, so totals only grow. Context is the largest value.
    pub fn record_usage(&self, id: i64, u: &Usage) -> Result<()> {
        let n = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
        self.0.execute(
            "INSERT INTO run_usage(task,nano_aiu,input,output,cached,context_tokens,context_size,version)
             VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(task) DO UPDATE SET
             nano_aiu=max(nano_aiu,excluded.nano_aiu), input=max(input,excluded.input),
             output=max(output,excluded.output), cached=max(cached,excluded.cached),
             context_tokens=max(context_tokens,excluded.context_tokens),
             context_size=CASE WHEN excluded.context_size>0 THEN excluded.context_size ELSE context_size END,
             version=coalesce(excluded.version,version)",
            params![id, n(u.nano_aiu), n(u.input), n(u.output), n(u.cached), n(u.context_tokens),
                n(u.context_size), u.version],
        )?;
        Ok(())
    }
    pub fn run_aic(&self, id: i64) -> Result<f64> {
        let nano = self
            .0
            .query_row("SELECT nano_aiu FROM run_usage WHERE task=?", [id], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(credits(nano.unwrap_or_default()))
    }
    /// Everything that descends from the same first task, including follow-up work after merges.
    pub fn goal_aic(&self, id: i64) -> Result<f64> {
        Ok(credits(self.0.query_row(
            &format!(
                "{GOAL} SELECT coalesce(sum(nano_aiu),0) FROM
                 (SELECT task,nano_aiu FROM run_usage UNION ALL SELECT task,nano_aiu FROM past_runs)
                 WHERE task IN (SELECT id FROM goal)"
            ),
            [id],
            |r| r.get(0),
        )?))
    }
    pub fn day_aic(&self) -> Result<f64> {
        Ok(credits(self.0.query_row(
            "SELECT coalesce(sum(nano_aiu),0) FROM
             (SELECT u.nano_aiu,r.started FROM run_usage u JOIN runs r ON r.task=u.task
              UNION ALL SELECT nano_aiu,started FROM past_runs)
             WHERE started > unixepoch()-86400",
            [],
            |r| r.get(0),
        )?))
    }
    /// Credits of finished runs by these agents, newest first.
    pub fn past(&self, agent: &str, role: &[&str]) -> Result<Vec<Past>> {
        let mut stmt = self.0.prepare(
            "SELECT t.agent,json_extract(r.route,'$.model'),d.difficulty,u.nano_aiu FROM runs r
             JOIN tasks t ON t.id=r.task JOIN route_decisions d ON d.task=r.task JOIN run_usage u ON u.task=r.task
             WHERE r.ended IS NOT NULL AND u.nano_aiu>0 AND t.state IN ('submitted','publishing','merged','rejected','done')
             ORDER BY r.ended DESC,r.task DESC LIMIT 400",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut past = Vec::new();
        for row in rows {
            let (who, model, difficulty, nano) = row?;
            if role.contains(&who.as_str()) {
                past.push(Past {
                    same_agent: who == agent,
                    model,
                    difficulty: serde_json::from_str(&difficulty)?,
                    aic: credits(nano),
                });
            }
        }
        Ok(past)
    }
    /// The largest share of the normal context window in the last runs of an agent.
    pub fn context_need(&self, agent: &str) -> Result<Option<f64>> {
        Ok(self.0.query_row(
            "SELECT max(1.0*context_tokens/context_size) FROM
             (SELECT u.context_tokens,u.context_size FROM run_usage u JOIN tasks t ON t.id=u.task
              JOIN runs r ON r.task=u.task WHERE t.agent=? AND u.context_size>0
              AND coalesce(json_extract(r.route,'$.context'),'default')='default'
              ORDER BY r.started DESC LIMIT 8)",
            [agent],
            |r| r.get(0),
        )?)
    }
    /// Unread messages for an agent after `noticed`: the newest ID, and who sent them.
    pub fn unread(&self, agent: &str, noticed: i64) -> Result<Option<(i64, usize, String)>> {
        let mut stmt = self.0.prepare(
            "SELECT m.id,t.agent FROM messages m JOIN tasks t ON t.id=m.source
             WHERE m.recipient=?1 AND m.id>max(?2,coalesce((SELECT seen FROM inbox_marks WHERE agent=?1),0))
             ORDER BY m.id",
        )?;
        let rows: Vec<(i64, String)> = stmt
            .query_map(params![agent, noticed], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let Some(last) = rows.last().map(|r| r.0) else {
            return Ok(None);
        };
        let mut from: Vec<_> = rows.iter().map(|r| r.1.clone()).collect();
        from.sort();
        from.dedup();
        Ok(Some((last, rows.len(), from.join(", "))))
    }
}
