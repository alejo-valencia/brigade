use crate::{
    config::{Agent, Profile, Route, Settings, Workspace},
    git::valid_scope,
    selection::{Decision, Outcomes},
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QaOutcome {
    Pass,
    Fail,
    Blocked,
}
impl QaOutcome {
    fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    Preparing,
    Running,
    Submitted,
    Publishing,
    Merged,
    Done,
    Canceled,
    Failed,
}
impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Preparing => "preparing",
            Self::Running => "running",
            Self::Submitted => "submitted",
            Self::Publishing => "publishing",
            Self::Merged => "merged",
            Self::Done => "done",
            Self::Canceled => "canceled",
            Self::Failed => "failed",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: i64,
    pub parent: Option<i64>,
    pub agent: String,
    pub team: String,
    pub repo: Option<String>,
    pub title: String,
    pub scope: String,
    pub profile: Profile,
    pub state: State,
    pub base: Option<String>,
    pub sha: Option<String>,
}

pub struct Store(Connection);
impl Store {
    pub fn open(ws: &Workspace) -> Result<Self> {
        let conn = Connection::open(ws.dir.join("state.db"))?;
        conn.busy_timeout(Duration::from_secs(3))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;
        CREATE TABLE IF NOT EXISTS tasks(
          id INTEGER PRIMARY KEY, parent INTEGER REFERENCES tasks, agent TEXT NOT NULL, team TEXT NOT NULL, repo TEXT,
          title TEXT NOT NULL, scope TEXT NOT NULL, profile TEXT NOT NULL, state TEXT NOT NULL,
          base TEXT, sha TEXT);
        CREATE TABLE IF NOT EXISTS runs(task INTEGER PRIMARY KEY REFERENCES tasks,driver TEXT NOT NULL,route TEXT NOT NULL,
          pid INTEGER NOT NULL, started INTEGER NOT NULL DEFAULT(unixepoch()), ended INTEGER);
        CREATE TABLE IF NOT EXISTS route_decisions(task INTEGER PRIMARY KEY REFERENCES runs(task),
          difficulty TEXT NOT NULL, decision TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS route_feedback(task INTEGER PRIMARY KEY REFERENCES runs(task),
          passed INTEGER NOT NULL CHECK(passed IN (0,1)));
        CREATE TABLE IF NOT EXISTS qa_verdicts(qa INTEGER PRIMARY KEY REFERENCES tasks(id),
          source INTEGER NOT NULL REFERENCES tasks(id), repo TEXT NOT NULL, sha TEXT NOT NULL,
          outcome TEXT NOT NULL CHECK(outcome IN ('pass','fail','blocked')), evidence TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS qa_verdict_source ON qa_verdicts(source,qa);
        CREATE TABLE IF NOT EXISTS target_baselines(task INTEGER PRIMARY KEY REFERENCES tasks,stamp TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS events(id INTEGER PRIMARY KEY,task INTEGER REFERENCES tasks,kind TEXT NOT NULL,
          detail TEXT NOT NULL, at INTEGER NOT NULL DEFAULT(unixepoch()));
        CREATE INDEX IF NOT EXISTS events_task_kind ON events(task,kind);
        CREATE INDEX IF NOT EXISTS tasks_agent_repo ON tasks(agent,repo,id);
        CREATE TABLE IF NOT EXISTS messages(id INTEGER PRIMARY KEY, source INTEGER NOT NULL REFERENCES tasks,
          recipient TEXT NOT NULL, body TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS trigger_firings(source INTEGER NOT NULL REFERENCES tasks,rule TEXT NOT NULL,
          child INTEGER NOT NULL REFERENCES tasks,PRIMARY KEY(source,rule));
        CREATE TABLE IF NOT EXISTS proposals(id TEXT PRIMARY KEY, task INTEGER NOT NULL REFERENCES tasks,
          title TEXT NOT NULL, body TEXT NOT NULL, accepted INTEGER NOT NULL DEFAULT 0);
        CREATE VIRTUAL TABLE IF NOT EXISTS knowledge USING fts5(path UNINDEXED,body);")?;
        Ok(Self(conn))
    }
    pub fn create(
        &mut self,
        parent: Option<i64>,
        id: &str,
        a: &Agent,
        title: &str,
        scope: &str,
        profile: &Profile,
    ) -> Result<i64> {
        ensure!(
            !title.trim().is_empty() && title.len() <= 8192,
            "task brief must be 1 to 8192 bytes"
        );
        ensure!(valid_scope(scope),"scope must be a repository-relative file/directory or '.'; protected paths are not allowed");
        let tx = self.0.transaction()?;
        tx.execute("INSERT INTO tasks(parent,agent,team,repo,title,scope,profile,state) VALUES(?,?,?,?,?,?,?,'queued')",
            params![parent,id,a.team,a.repo,title,scope,serde_json::to_string(profile)?])?;
        let task = tx.last_insert_rowid();
        audit(&tx, task, "queued", id)?;
        tx.commit()?;
        Ok(task)
    }
    pub fn task(&self, id: i64) -> Result<Task> {
        self.0.query_row("SELECT id,parent,agent,team,repo,title,scope,profile,state,base,sha FROM tasks WHERE id=?",[id], |row|{
            let profile:String=row.get(7)?;
            let state:String=row.get(8)?;
            let parse_err=|e|rusqlite::Error::FromSqlConversionFailure(8,rusqlite::types::Type::Text,Box::new(e));
            Ok(Task{id:row.get(0)?,parent:row.get(1)?,agent:row.get(2)?,team:row.get(3)?,repo:row.get(4)?,
                title:row.get(5)?,scope:row.get(6)?,profile:serde_json::from_str(&profile).map_err(parse_err)?,
                state:serde_json::from_value(Value::String(state)).map_err(parse_err)?,base:row.get(9)?,sha:row.get(10)?})
        }).optional()?.with_context(||format!("no task {id}"))
    }
    pub fn tasks(&self) -> Result<Vec<Task>> {
        let mut stmt = self.0.prepare("SELECT id FROM tasks ORDER BY id DESC")?;
        let ids = stmt.query_map([], |r| r.get::<_, i64>(0))?;
        ids.map(|id| self.task(id?)).collect()
    }
    pub fn start(
        &mut self,
        id: i64,
        source: Option<(&str, &str)>,
        driver: &str,
        decision: &Decision,
        pid: u32,
    ) -> Result<()> {
        let route = decision
            .route
            .as_ref()
            .context("cannot start without a model route")?;
        let tx = self.0.transaction()?;
        ensure!(
            tx.execute(
                "UPDATE tasks SET state='running',base=? WHERE id=? AND state='preparing'",
                params![source.map(|s| s.0), id]
            )? == 1,
            "task is no longer preparing"
        );
        tx.execute(
            "INSERT INTO runs(task,driver,route,pid) VALUES(?,?,?,?)",
            params![id, driver, serde_json::to_string(route)?, pid],
        )?;
        tx.execute(
            "INSERT INTO route_decisions(task,difficulty,decision) VALUES(?,?,?)",
            params![
                id,
                serde_json::to_string(&decision.difficulty)?,
                serde_json::to_string(decision)?
            ],
        )?;
        audit(
            &tx,
            id,
            "route.selected",
            &json!({"mode":decision.mode,"model":route.model,"difficulty":decision.difficulty})
                .to_string(),
        )?;
        if let Some((_, stamp)) = source {
            tx.execute(
                "INSERT INTO target_baselines(task,stamp) VALUES(?,?)",
                params![id, stamp],
            )?;
        }
        audit(&tx, id, "running", driver)?;
        tx.commit()?;
        Ok(())
    }
    pub fn run_route(&self, id: i64) -> Result<Route> {
        let value: String = self
            .0
            .query_row("SELECT route FROM runs WHERE task=?", [id], |r| r.get(0))?;
        Ok(serde_json::from_str(&value)?)
    }
    pub fn recorded_decision(&self, id: i64) -> Result<Option<Value>> {
        let raw: Option<(String,Option<String>)> = self.0.query_row(
            "SELECT r.route,d.decision FROM runs r LEFT JOIN route_decisions d ON d.task=r.task WHERE r.task=?",
            [id], |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
        match raw {
            Some((_, Some(d))) => Ok(Some(serde_json::from_str(&d)?)),
            Some((r, None)) => Ok(Some(
                json!({"mode":"legacy","route":serde_json::from_str::<Route>(&r)?,
                "reason":"this host version did not record a comparison at launch"}),
            )),
            None => Ok(None),
        }
    }
    pub fn model_history(
        &self,
        t: &Task,
        driver: &str,
        difficulty: Profile,
    ) -> Result<BTreeMap<String, Outcomes>> {
        // Count each assessed task once, not every gate attempt or post-submit process exit.
        let mut stmt = self.0.prepare(
            "WITH samples AS (
            SELECT t.id,r.ended,json_extract(r.route,'$.model') AS model,
              coalesce(f.passed, CASE WHEN t.state='merged' THEN 1
                WHEN t.state IN ('submitted','canceled') AND
                  (SELECT json_extract(e.detail,'$.code') FROM events e WHERE e.task=t.id
                   AND e.kind='gate.exit' ORDER BY e.id DESC LIMIT 1) != 0 THEN 0
                WHEN t.state='failed' AND EXISTS (SELECT 1 FROM events e WHERE e.task=t.id
                  AND e.kind='run.ended' AND e.detail GLOB 'exit code *')
                  AND NOT EXISTS (SELECT 1 FROM events e WHERE e.task=t.id AND e.kind='submitted')
                THEN 0 END) AS passed
            FROM tasks t JOIN runs r ON r.task=t.id
            LEFT JOIN route_decisions d ON d.task=t.id LEFT JOIN route_feedback f ON f.task=t.id
            WHERE t.agent=? AND t.repo IS ? AND r.driver=? AND r.ended IS NOT NULL
              AND coalesce(d.difficulty,t.profile)=?)
            SELECT model,passed FROM samples WHERE passed IS NOT NULL AND model!='auto'
            ORDER BY ended DESC,id DESC LIMIT 64",
        )?;
        let rows = stmt.query_map(
            params![t.agent, t.repo, driver, serde_json::to_string(&difficulty)?],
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
    pub fn route_feedback(&mut self, id: i64, passed: bool) -> Result<()> {
        let tx = self.0.transaction()?;
        let eligible:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM runs r JOIN tasks t ON t.id=r.task
          WHERE r.task=? AND r.ended IS NOT NULL AND t.state IN ('merged','done','failed','canceled')
          AND json_extract(r.route,'$.model')!='auto')",[id],|r| r.get(0))?;
        ensure!(
            eligible,
            "feedback requires a finished task with a recorded named model"
        );
        tx.execute(
            "INSERT INTO route_feedback(task,passed) VALUES(?,?)
          ON CONFLICT(task) DO UPDATE SET passed=excluded.passed",
            params![id, passed],
        )?;
        audit(
            &tx,
            id,
            "route.feedback",
            if passed { "pass" } else { "fail" },
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn target_baseline(&self, id: i64) -> Result<String> {
        self.0.query_row("SELECT stamp FROM target_baselines WHERE task=?",[id],|r|r.get(0)).optional()?.context("missing isolated target baseline; start a new task and keep the legacy checkout for inspection")
    }
    /// The host first verifies that the caller is a running QA agent. A verdict is
    /// immutable; a new assessment requires a new independently dispatched QA task.
    pub fn qa_verdict(
        &mut self,
        qa: &Task,
        source: i64,
        sha: &str,
        outcome: QaOutcome,
        evidence: &str,
    ) -> Result<Value> {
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
        let mut stmt = self.0.prepare(
            "SELECT t.agent,t.id,t.state,v.outcome,v.evidence FROM qa_verdicts v
            JOIN tasks t ON t.id=v.qa WHERE v.source=? AND v.repo=? AND v.sha=? ORDER BY t.id DESC",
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
    pub fn change(
        &mut self,
        id: i64,
        from: &[State],
        to: State,
        detail: &str,
        sha: Option<&str>,
    ) -> Result<()> {
        let state = self.task(id)?.state;
        ensure!(
            from.contains(&state),
            "task {id} is {state:?}; cannot change to {to:?}"
        );
        let tx = self.0.transaction()?;
        ensure!(
            tx.execute(
                "UPDATE tasks SET state=?,sha=coalesce(?,sha) WHERE id=? AND state=?",
                params![to.name(), sha, id, state.name()]
            )? == 1,
            "task changed concurrently"
        );
        audit(&tx, id, to.name(), detail)?;
        tx.commit()?;
        Ok(())
    }
    pub fn event(&self, id: i64, kind: &str, detail: &str) -> Result<()> {
        self.0.execute(
            "INSERT INTO events(task,kind,detail) VALUES(?,?,?)",
            params![id, kind, detail],
        )?;
        Ok(())
    }
    pub fn end_run(&mut self, id: i64, reason: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute(
            "UPDATE runs SET ended=unixepoch() WHERE task=? AND ended IS NULL",
            [id],
        )?;
        tx.execute(
            "UPDATE tasks SET state='failed' WHERE id=? AND state='running'",
            [id],
        )?;
        audit(&tx, id, "run.ended", reason)?;
        tx.commit()?;
        Ok(())
    }
    pub fn recover(&mut self) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute("INSERT INTO events(task,kind,detail) SELECT id,'failed','host interrupted during publication; inspect target HEAD before starting new work' FROM tasks WHERE state='publishing'",[])?;
        tx.execute(
            "UPDATE tasks SET state='failed' WHERE state='publishing'",
            [],
        )?;
        tx.execute("INSERT INTO events(task,kind,detail) SELECT id,'failed','host interrupted while preparing a checkout; retained files were not reused' FROM tasks WHERE state='preparing'",[])?;
        tx.execute(
            "UPDATE tasks SET state='failed' WHERE state='preparing'",
            [],
        )?;
        tx.commit()?;
        let pending = {
            let mut stmt = self
                .0
                .prepare("SELECT task FROM runs WHERE ended IS NULL")?;
            let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in pending {
            // A persisted PID might have been reused. Never signal it after a restart.
            if self.task(id)?.state == State::Submitted {
                self.change(
                    id,
                    &[State::Submitted],
                    State::Failed,
                    "unconfirmed process exit after host restart",
                    None,
                )?;
            }
            self.end_run(
                id,
                "host interrupted; inspect the retained worktree before retrying",
            )?;
        }
        Ok(())
    }
    pub fn events(&self, id: i64) -> Result<Vec<Value>> {
        self.task(id)?;
        let mut stmt = self
            .0
            .prepare("SELECT kind,detail,at FROM events WHERE task=? ORDER BY id")?;
        let rows=stmt.query_map([id],|r|Ok(json!({"event":r.get::<_,String>(0)?,"detail":r.get::<_,String>(1)?,"at":r.get::<_,i64>(2)?})))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn message(&mut self, task: i64, to: &str, body: &str) -> Result<i64> {
        ensure!(
            !body.trim().is_empty() && body.len() <= 4096,
            "message must be 1 to 4096 bytes"
        );
        let tx = self.0.transaction()?;
        let turns: i64 = tx.query_row(
            "SELECT count(*) FROM messages WHERE source=? AND recipient=?",
            params![task, to],
            |r| r.get(0),
        )?;
        ensure!(
            turns < 6,
            "contact message limit reached; escalate to the operator"
        );
        tx.execute(
            "INSERT INTO messages(source,recipient,body) VALUES(?,?,?)",
            params![task, to, body],
        )?;
        let id = tx.last_insert_rowid();
        audit(&tx, task, "message.sent", to)?;
        tx.commit()?;
        Ok(id)
    }
    pub fn inbox(&self, agent: &str, after: i64) -> Result<Vec<Value>> {
        let mut stmt = self.0.prepare(
            "SELECT m.id,m.source,m.body,CASE WHEN t.state='merged' THEN t.sha END
             FROM messages m JOIN tasks t ON t.id=m.source
             WHERE m.recipient=? AND m.id>? ORDER BY m.id LIMIT 20",
        )?;
        let rows = stmt.query_map(params![agent, after], |r| {
            Ok(
                json!({"id":r.get::<_,i64>(0)?, "from_task":r.get::<_,i64>(1)?,
                "body":r.get::<_,String>(2)?, "published_sha":r.get::<_,Option<String>>(3)?}),
            )
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn merged(&mut self, t: &Task, sha: &str, s: &Settings) -> Result<Vec<i64>> {
        let tx = self.0.transaction()?;
        ensure!(
            tx.execute(
                "UPDATE tasks SET state='merged' WHERE id=? AND state='publishing' AND sha=?",
                params![t.id, sha]
            )? == 1,
            "not the approved submission"
        );
        audit(&tx, t.id, "task.merged", sha)?;
        let mut children = Vec::new();
        for (rule, tr) in &s.on_merge {
            if t.repo.as_ref() != Some(&tr.repo) {
                continue;
            }
            let a = &s.agents[&tr.planner];
            let title = format!(
                "Plan follow-up for {} (rule {}): {} merged at {}: {}",
                a.team, rule, tr.repo, sha, t.title
            );
            tx.execute("INSERT INTO tasks(parent,agent,team,repo,title,scope,profile,state) VALUES(?,?,?,?,?,'.',?,'queued')",
                params![t.id,tr.planner,a.team,a.repo,title,serde_json::to_string(&Profile::Deep)?])?;
            let child = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO trigger_firings(source,rule,child) VALUES(?,?,?)",
                params![t.id, rule, child],
            )?;
            audit(&tx, child, "queued", rule)?;
            children.push(child);
        }
        tx.commit()?;
        Ok(children)
    }
    pub fn reindex(&mut self, ws: &Workspace, s: &Settings) -> Result<usize> {
        let tx = self.0.transaction()?;
        tx.execute("DELETE FROM knowledge", [])?;
        fn visit(tx: &Transaction<'_>, root: &Path, path: &Path) -> Result<usize> {
            let m = fs::symlink_metadata(path)?;
            if m.is_symlink() {
                return Ok(0);
            }
            if m.is_dir() {
                let mut count = 0;
                for child in fs::read_dir(path)? {
                    let child = child?;
                    if !child.file_name().to_string_lossy().starts_with('.') {
                        count += visit(tx, root, &child.path())?;
                    }
                }
                return Ok(count);
            }
            if m.is_file()
                && m.len() <= 256 * 1024
                && path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("md"))
            {
                tx.execute(
                    "INSERT INTO knowledge(path,body) VALUES(?,?)",
                    params![
                        path.strip_prefix(root)?.to_string_lossy(),
                        fs::read_to_string(path)?
                    ],
                )?;
                return Ok(1);
            }
            Ok(0)
        }
        let mut count = visit(&tx, &ws.root, &ws.dir.join("knowledge"))?;
        for p in &s.doc_paths {
            count += visit(&tx, &ws.root, &ws.root.join(p))?;
        }
        tx.commit()?;
        Ok(count)
    }
    pub fn search(&self, query: &str) -> Result<Vec<Value>> {
        ensure!(
            !query.trim().is_empty() && query.len() <= 500,
            "search must be 1 to 500 bytes"
        );
        let mut stmt=self.0.prepare("SELECT path,snippet(knowledge,1,'[',']','...',20) FROM knowledge WHERE knowledge MATCH ? ORDER BY rank LIMIT 10")?;
        let rows = stmt.query_map([query], |r| {
            Ok(json!({"path":r.get::<_,String>(0)?,"excerpt":r.get::<_,String>(1)?}))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn propose(&mut self, id: &str, task: i64, title: &str, body: &str) -> Result<()> {
        ensure!(
            !title.trim().is_empty()
                && title.len() <= 160
                && !title.contains(['\n', '\r'])
                && !body.trim().is_empty()
                && body.len() <= 8192,
            "use a one-line title (max 160 bytes) and a body of 1 to 8192 bytes"
        );
        let tx = self.0.transaction()?;
        tx.execute(
            "INSERT INTO proposals(id,task,title,body) VALUES(?,?,?,?)",
            params![id, task, title, body],
        )?;
        audit(&tx, task, "knowledge.proposed", id)?;
        tx.commit()?;
        Ok(())
    }
    pub fn proposals(&self) -> Result<Vec<Value>> {
        let mut stmt = self
            .0
            .prepare("SELECT id,task,title,body FROM proposals WHERE accepted=0 ORDER BY rowid")?;
        let rows=stmt.query_map([],|r|Ok(json!({"id":r.get::<_,String>(0)?,"task":r.get::<_,i64>(1)?,"title":r.get::<_,String>(2)?,"body":r.get::<_,String>(3)?})))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn accept(&mut self, ws: &Workspace, id: &str) -> Result<()> {
        let (task, title, body): (i64, String, String) = self
            .0
            .query_row(
                "SELECT task,title,body FROM proposals WHERE id=? AND accepted=0",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .context("unknown or already accepted proposal")?;
        let rel = format!("knowledge/{id}.md");
        let dest = ws.dir.join(&rel);
        let text = format!("# {title}\n\n{body}\n");
        // Safe to retry if interrupted between publishing the file, committing, and updating SQLite.
        if dest.exists() {
            ensure!(
                fs::read_to_string(&dest)? == text,
                "knowledge file changed; review it before retrying"
            );
        } else {
            let mut tmp = tempfile::NamedTempFile::new_in(ws.dir.join("knowledge"))?;
            std::io::Write::write_all(&mut tmp, text.as_bytes())?;
            tmp.persist_noclobber(&dest)?;
        }
        let tracked = crate::git::git(&ws.dir, &["ls-tree", "--name-only", "HEAD", "--", &rel])?;
        if tracked.is_empty() {
            crate::git::config_commit(&ws.dir, &[&rel], "Accept reviewed workspace knowledge")?;
        } else {
            ensure!(
                crate::git::git(&ws.dir, &["show", &format!("HEAD:{rel}")])? == text.trim_end(),
                "knowledge differs from reviewed commit"
            );
        }
        let tx = self.0.transaction()?;
        tx.execute("UPDATE proposals SET accepted=1 WHERE id=?", [id])?;
        audit(&tx, task, "knowledge.accepted", id)?;
        tx.commit()?;
        Ok(())
    }
}
fn audit(tx: &Transaction<'_>, task: i64, kind: &str, detail: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO events(task,kind,detail) VALUES(?,?,?)",
        params![task, kind, detail],
    )?;
    Ok(())
}
