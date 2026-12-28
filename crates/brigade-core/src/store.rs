use crate::{
    config::{Agent, Profile, Route, Settings, Workspace},
    git::valid_scope,
    selection::Decision,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, types::Type, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, path::Path, time::Duration};

mod plan;
mod review;
mod usage;
pub use plan::{Link, Rejection, Relation, Wait, CORRECTIONS};
pub use review::{Feedback, Review};
pub use usage::Usage;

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
    fn parse(s: &str) -> Option<Self> {
        [Self::Pass, Self::Fail, Self::Blocked]
            .into_iter()
            .find(|o| o.name() == s)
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
    /// QA, the tests or a conflict stopped this submission. A correction can follow.
    Rejected,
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
            Self::Rejected => "rejected",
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

/// A task to queue for one agent.
pub struct NewTask<'a> {
    pub parent: Option<i64>,
    pub agent: &'a str,
    pub member: &'a Agent,
    pub title: &'a str,
    pub scope: &'a str,
    pub profile: Profile,
    pub link: Option<Link>,
    /// Tasks that must have a result before this one can start.
    pub after: &'a [i64],
}

/// A task as the board shows it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card {
    #[serde(flatten)]
    pub task: Task,
    pub model: Option<String>,
    /// The verdict that this QA task recorded.
    pub verdict: Option<QaOutcome>,
    /// AI credits that this run used.
    pub aic: Option<f64>,
    pub link: Option<Link>,
    #[serde(default)]
    pub after: Vec<i64>,
    /// Where this task is in its flow, in words for the operator.
    #[serde(default)]
    pub stage: Option<String>,
    /// What the operator must do now, if anything.
    #[serde(default)]
    pub needs_you: Option<String>,
}

const TASK: &str =
    "t.id,t.parent,t.agent,t.team,t.repo,t.title,t.scope,t.profile,t.state,t.base,t.sha";
fn read_task(row: &Row<'_>) -> rusqlite::Result<Task> {
    let bad = |e| rusqlite::Error::FromSqlConversionFailure(8, Type::Text, Box::new(e));
    Ok(Task {
        id: row.get(0)?,
        parent: row.get(1)?,
        agent: row.get(2)?,
        team: row.get(3)?,
        repo: row.get(4)?,
        title: row.get(5)?,
        scope: row.get(6)?,
        profile: serde_json::from_str(&row.get::<_, String>(7)?).map_err(bad)?,
        state: serde_json::from_value(Value::String(row.get(8)?)).map_err(bad)?,
        base: row.get(9)?,
        sha: row.get(10)?,
    })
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
        CREATE TABLE IF NOT EXISTS run_exclusions(task INTEGER PRIMARY KEY REFERENCES runs(task));
        CREATE TABLE IF NOT EXISTS run_usage(task INTEGER PRIMARY KEY REFERENCES tasks(id),
          nano_aiu INTEGER NOT NULL, input INTEGER NOT NULL, output INTEGER NOT NULL, cached INTEGER NOT NULL,
          context_tokens INTEGER NOT NULL, context_size INTEGER NOT NULL, version TEXT);
        CREATE TABLE IF NOT EXISTS task_deps(task INTEGER NOT NULL REFERENCES tasks(id),
          needs INTEGER NOT NULL REFERENCES tasks(id), PRIMARY KEY(task,needs));
        CREATE TABLE IF NOT EXISTS task_links(task INTEGER PRIMARY KEY REFERENCES tasks(id),
          relation TEXT NOT NULL, target INTEGER NOT NULL REFERENCES tasks(id));
        CREATE INDEX IF NOT EXISTS task_links_target ON task_links(target,relation);
        CREATE TABLE IF NOT EXISTS moves(id INTEGER PRIMARY KEY, task INTEGER NOT NULL REFERENCES tasks(id),
          old_base TEXT NOT NULL, old_sha TEXT NOT NULL, new_sha TEXT NOT NULL, shared INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS run_commands(id INTEGER PRIMARY KEY, task INTEGER NOT NULL REFERENCES tasks(id),
          command TEXT NOT NULL, result TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS run_commands_task ON run_commands(task);
        CREATE TABLE IF NOT EXISTS task_files(task INTEGER NOT NULL REFERENCES tasks(id), path TEXT NOT NULL,
          PRIMARY KEY(task,path));
        CREATE TABLE IF NOT EXISTS task_steps(task INTEGER NOT NULL REFERENCES tasks(id), step TEXT NOT NULL,
          note TEXT NOT NULL, PRIMARY KEY(task,step));
        CREATE TABLE IF NOT EXISTS proposal_targets(id TEXT PRIMARY KEY REFERENCES proposals(id), path TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS team_proposals(id INTEGER PRIMARY KEY, task INTEGER NOT NULL REFERENCES tasks(id),
          change TEXT NOT NULL, reason TEXT NOT NULL, accepted INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS past_runs(id INTEGER PRIMARY KEY, task INTEGER NOT NULL REFERENCES tasks(id),
          driver TEXT NOT NULL, route TEXT NOT NULL, difficulty TEXT, started INTEGER NOT NULL, ended INTEGER,
          nano_aiu INTEGER NOT NULL, reason TEXT NOT NULL, passed INTEGER);
        CREATE INDEX IF NOT EXISTS past_runs_task ON past_runs(task);
        CREATE TABLE IF NOT EXISTS inbox_marks(agent TEXT PRIMARY KEY, seen INTEGER NOT NULL);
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
    pub fn create(&mut self, new: NewTask<'_>) -> Result<i64> {
        ensure!(
            !new.title.trim().is_empty() && new.title.len() <= 8192,
            "task brief must be 1 to 8192 bytes"
        );
        ensure!(valid_scope(new.scope),"scope must be a repository-relative file/directory or '.'; protected paths are not allowed");
        let tx = self.0.transaction()?;
        tx.execute("INSERT INTO tasks(parent,agent,team,repo,title,scope,profile,state) VALUES(?,?,?,?,?,?,?,'queued')",
            params![new.parent,new.agent,new.member.team,new.member.repo,new.title,new.scope,serde_json::to_string(&new.profile)?])?;
        let task = tx.last_insert_rowid();
        Self::attach(&tx, task, new.link, new.after)?;
        audit(&tx, task, "queued", new.agent)?;
        tx.commit()?;
        Ok(task)
    }
    pub fn task(&self, id: i64) -> Result<Task> {
        self.0
            .query_row(
                &format!("SELECT {TASK} FROM tasks t WHERE t.id=?"),
                [id],
                read_task,
            )
            .optional()?
            .with_context(|| format!("no task {id}"))
    }
    pub fn tasks(&self) -> Result<Vec<Task>> {
        let mut stmt = self
            .0
            .prepare(&format!("SELECT {TASK} FROM tasks t ORDER BY t.id DESC"))?;
        let rows = stmt.query_map([], read_task)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// Queued and submitted tasks, oldest first.
    pub fn open_tasks(&self) -> Result<Vec<Task>> {
        let mut stmt = self.0.prepare(&format!(
            "SELECT {TASK} FROM tasks t WHERE t.state IN ('queued','submitted') ORDER BY t.id"
        ))?;
        let rows = stmt.query_map([], read_task)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// Tasks with the facts an operator needs to judge them, newest first.
    pub fn cards(&self) -> Result<Vec<Card>> {
        let mut stmt = self.0.prepare(&format!(
            "SELECT {TASK},json_extract(r.route,'$.model'),v.outcome,
               CASE WHEN u.task IS NOT NULL OR p.nano IS NOT NULL
                 THEN (coalesce(u.nano_aiu,0)+coalesce(p.nano,0))/1e9 END FROM tasks t
             LEFT JOIN runs r ON r.task=t.id LEFT JOIN qa_verdicts v ON v.qa=t.id
             LEFT JOIN run_usage u ON u.task=t.id
             LEFT JOIN (SELECT task,sum(nano_aiu) AS nano FROM past_runs GROUP BY task) p ON p.task=t.id
             ORDER BY t.id DESC"
        ))?;
        let rows = stmt.query_map([], |row| {
            Ok(Card {
                task: read_task(row)?,
                model: row.get(11)?,
                verdict: row
                    .get::<_, Option<String>>(12)?
                    .as_deref()
                    .and_then(QaOutcome::parse),
                aic: row.get(13)?,
                link: None,
                after: Vec::new(),
                stage: None,
                needs_you: None,
            })
        })?;
        let mut cards: Vec<Card> = rows.collect::<rusqlite::Result<_>>()?;
        for card in &mut cards {
            card.link = self.link(card.task.id)?;
            card.after = self.needs(card.task.id)?;
        }
        Ok(cards)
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
                "INSERT INTO target_baselines(task,stamp) VALUES(?,?)
                 ON CONFLICT(task) DO UPDATE SET stamp=excluded.stamp",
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
    pub fn target_baseline(&self, id: i64) -> Result<String> {
        self.0.query_row("SELECT stamp FROM target_baselines WHERE task=?",[id],|r|r.get(0)).optional()?.context("missing isolated target baseline; start a new task and keep the legacy checkout for inspection")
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
    /// Without `after`, returns unread messages and marks them as read.
    pub fn inbox(&self, agent: &str, after: Option<i64>) -> Result<Vec<Value>> {
        let seen: i64 = self.0.query_row(
            "SELECT coalesce((SELECT seen FROM inbox_marks WHERE agent=?),0)",
            [agent],
            |r| r.get(0),
        )?;
        let after = after.unwrap_or(seen);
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
        let messages: Vec<Value> = rows.collect::<rusqlite::Result<_>>()?;
        if let Some(last) = messages.last().and_then(|m| m["id"].as_i64()) {
            self.0.execute(
                "INSERT INTO inbox_marks(agent,seen) VALUES(?,?)
                 ON CONFLICT(agent) DO UPDATE SET seen=max(seen,excluded.seen)",
                params![agent, last],
            )?;
        }
        Ok(messages)
    }
    pub fn merged(&mut self, t: &Task, sha: &str, s: &Settings) -> Result<Vec<i64>> {
        let files = self.files(t.id)?;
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
            if !tr.when.accepts(&files) {
                audit(&tx, t.id, "trigger.skipped", rule)?;
                continue;
            }
            let a = &s.agents[&tr.planner];
            let first: String = t.title.chars().take(4000).collect();
            let title = format!(
                "Plan follow-up work for {} (rule {rule}). {} merged a change at {sha}. Decide what {} must change, and create the tasks. If nothing is necessary, say why in a message to the master and finish.\n\nThe merged work:\n{first}",
                a.team, tr.repo, a.team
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
    /// Documents that agents can read, with their size in bytes.
    pub fn documents(&self) -> Result<Vec<(String, usize)>> {
        let mut stmt = self
            .0
            .prepare("SELECT path,length(CAST(body AS BLOB)) FROM knowledge ORDER BY path")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// A part of a document, and where the next part starts.
    pub fn document(&self, path: &str, from: usize) -> Result<(String, Option<usize>)> {
        const PAGE: usize = 24 * 1024;
        let body: String = self
            .0
            .query_row("SELECT body FROM knowledge WHERE path=?", [path], |r| {
                r.get(0)
            })
            .optional()?
            .with_context(|| format!("no document {path:?}; see `documents` in task_brief"))?;
        ensure!(
            body.is_char_boundary(from) && from <= body.len(),
            "`from` must be 0 or the `next` value of the last answer"
        );
        let mut end = body.len().min(from + PAGE);
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        Ok((body[from..end].into(), (end < body.len()).then_some(end)))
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
    /// `replaces` names an accepted note, as `documents` lists it.
    pub fn propose(
        &mut self,
        id: &str,
        task: i64,
        title: &str,
        body: &str,
        replaces: Option<&str>,
    ) -> Result<()> {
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
        if let Some(path) = replaces {
            let note = path
                .strip_prefix(".brigade/knowledge/")
                .is_some_and(|n| !n.contains(['/', '\\']));
            let known: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM knowledge WHERE path=?)",
                [path],
                |r| r.get(0),
            )?;
            ensure!(
                note && known,
                "only an accepted note in .brigade/knowledge can be replaced, not {path:?}"
            );
            tx.execute(
                "INSERT INTO proposal_targets(id,path) VALUES(?,?)",
                params![id, path],
            )?;
        }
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
        let target: Option<String> = self
            .0
            .query_row("SELECT path FROM proposal_targets WHERE id=?", [id], |r| {
                r.get(0)
            })
            .optional()?;
        let text = format!("# {title}\n\n{body}\n");
        if let Some(path) = target {
            let rel = path.trim_start_matches(".brigade/").to_owned();
            let mut tmp = tempfile::NamedTempFile::new_in(ws.dir.join("knowledge"))?;
            std::io::Write::write_all(&mut tmp, text.as_bytes())?;
            tmp.persist(ws.dir.join(&rel))?;
            if !crate::git::git(&ws.dir, &["status", "--porcelain", "--", &rel])?.is_empty() {
                crate::git::config_commit(
                    &ws.dir,
                    &[&rel],
                    "Replace reviewed workspace knowledge",
                )?;
            }
            let tx = self.0.transaction()?;
            tx.execute("UPDATE proposals SET accepted=1 WHERE id=?", [id])?;
            audit(&tx, task, "knowledge.accepted", id)?;
            tx.commit()?;
            return Ok(());
        }
        let rel = format!("knowledge/{id}.md");
        let dest = ws.dir.join(&rel);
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
