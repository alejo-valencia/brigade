//! A real host with two repositories and offline agents.
#![allow(dead_code)]
use brigade_core::{config::Workspace, store::Store};
use brigade_runtime::ipc::{call, Request};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const BIN: &str = env!("CARGO_BIN_EXE_brigade");
pub struct Fixture {
    _temp: tempfile::TempDir,
    pub ws: Workspace,
    host: Child,
}
pub fn cli(root: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("-w")
        .arg(root)
        .args(args)
        .env_remove("BRIGADE_WORKSPACE")
        .env_remove("BRIGADE_RUN_TOKEN")
        .output()
        .unwrap()
}
pub fn ok(root: &Path, args: &[&str]) -> Value {
    let out = cli(root, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
pub fn review(root: &Path, task: i64) -> Value {
    ok(root, &["review", &task.to_string()])
}
pub fn merge(root: &Path, task: i64, commit: &str, receipt: &Value) -> Output {
    cli(
        root,
        &[
            "merge",
            &task.to_string(),
            "--commit",
            commit,
            "--review",
            receipt["review"].as_str().unwrap(),
        ],
    )
}
#[track_caller]
pub fn until<T>(predicate: impl FnMut() -> Option<T>) -> T {
    until_with(predicate, || "condition not met".into())
}
#[track_caller]
pub fn until_with<T>(
    mut predicate: impl FnMut() -> Option<T>,
    diagnostic: impl Fn() -> String,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(t) = predicate() {
            return t;
        }
        assert!(Instant::now() < deadline, "timed out: {}", diagnostic());
        thread::sleep(Duration::from_millis(60))
    }
}
impl Fixture {
    /// Most tests control each step. The review flow has its own tests.
    pub fn flow(&self, qa: &str, autostart: &str) {
        let mut cfg = call(&self.ws, Request::Config).unwrap();
        for repo in cfg["repos"].as_object_mut().unwrap().values_mut() {
            repo["qa"] = qa.into();
        }
        cfg["autostart"] = autostart.into();
        let settings = Box::new(serde_json::from_value(cfg).unwrap());
        call(&self.ws, Request::Apply { settings }).unwrap();
    }
    pub fn new() -> Self {
        Self::with_global_config(None)
    }
    pub fn with_global_config(operator_config: Option<&str>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project folder");
        let created = Command::new(BIN).arg("demo").arg(&root).output().unwrap();
        assert!(
            created.status.success(),
            "{}",
            String::from_utf8_lossy(&created.stderr)
        );
        let ws = Workspace::at(&root).unwrap();
        let mut host = Command::new(BIN);
        if let Some(text) = operator_config {
            let file = temp.path().join("operator.gitconfig");
            fs::write(&file, text).unwrap();
            host.env("GIT_CONFIG_GLOBAL", file);
        }
        let host = host
            .arg("-w")
            .arg(&root)
            .arg("serve")
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut fixture = Self {
            _temp: temp,
            ws,
            host,
        };
        until(|| {
            assert!(fixture.host.try_wait().unwrap().is_none(), "host exited");
            call(&fixture.ws, Request::Status).ok()
        });
        fixture.flow("after_merge", "off");
        fixture
    }
    pub fn state(&self, id: i64, state: &str, ended: bool) -> Value {
        until_with(
            || {
                let board = call(&self.ws, Request::Status).unwrap();
                let task = board["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["id"] == id)
                    .unwrap();
                assert!(
                    task["state"] != "failed",
                    "task {id} failed: {}",
                    call(&self.ws, Request::Events { task: id }).unwrap()
                );
                (task["state"] == state && (!ended || board["live"].get(id.to_string()).is_none()))
                    .then(|| task.clone())
            },
            || {
                let board = call(&self.ws, Request::Status).unwrap();
                let task = board["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["id"] == id);
                format!("expected task {id} in {state} (ended={ended}); task={task:?}, live={}, events={:?}",
                board["live"], call(&self.ws, Request::Events { task: id }))
            },
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Ok(v) = call(&self.ws, Request::Status) {
            for key in v["live"].as_object().into_iter().flatten().map(|(k, _)| k) {
                let _ = call(
                    &self.ws,
                    Request::Cancel {
                        task: key.parse().unwrap(),
                        reason: "fixture cleanup".into(),
                    },
                );
            }
            for _ in 0..40 {
                if call(&self.ws, Request::Down).is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
        for _ in 0..50 {
            if self.host.try_wait().unwrap().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.host.kill();
        let _ = self.host.wait();
    }
}

pub fn add(root: &Path, agent: &str, title: &str) -> i64 {
    ok(root, &["add", agent, title])["id"].as_i64().unwrap()
}
impl Fixture {
    /// Run agents of one harness with a function of this test binary, or any other program.
    pub fn harness(&self, name: &str, agents: &[&str], args: &[&str], model: &str) {
        let mut cfg = call(&self.ws, Request::Config).unwrap();
        cfg["harnesses"][name] =
            serde_json::json!({"program":std::env::current_exe().unwrap(),"args":args});
        cfg["routing"][name] = serde_json::json!({"fast":{"model":model},"balanced":{"model":model},"deep":{"model":model}});
        for agent in agents {
            cfg["agents"][agent]["driver"] = name.into();
        }
        call(
            &self.ws,
            Request::Apply {
                settings: Box::new(serde_json::from_value(cfg).unwrap()),
            },
        )
        .unwrap();
    }
    /// A developer change that Brigade tested and merged.
    pub fn merged(&self, title: &str) -> (i64, String) {
        let root = &self.ws.root;
        let id = ok(root, &["add", "alpha-dev", title, "--scope", "demo.txt"])["id"]
            .as_i64()
            .unwrap();
        ok(root, &["start", &id.to_string()]);
        self.finish(id, "submitted");
        until(|| {
            let board = call(&self.ws, Request::Status).unwrap();
            let tasks = board["tasks"].as_array().unwrap().iter();
            let mut ready = tasks.filter(|t| t["stage"] == "ready to merge");
            ready.any(|t| t["id"] == id).then_some(())
        });
        let sha = Store::open(&self.ws)
            .unwrap()
            .task(id)
            .unwrap()
            .sha
            .unwrap();
        let result = merge(root, id, &sha, &review(root, id));
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        (id, sha)
    }
    pub fn finish(&self, id: i64, state: &str) {
        let line = cli(
            &self.ws.root,
            &["attach", &id.to_string(), "--line", "finish"],
        );
        assert!(line.status.success());
        self.state(id, state, true);
    }
}
