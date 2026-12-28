use brigade_core::{
    config::{Driver, Profile, Settings, Workspace},
    git,
    store::{QaOutcome, State, Store},
};
use brigade_runtime::ipc::{call, workspace_from_env, Request, Tool};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_brigade");
struct Fixture {
    _temp: tempfile::TempDir,
    ws: Workspace,
    host: Child,
}
fn cli(root: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("-w")
        .arg(root)
        .args(args)
        .env_remove("BRIGADE_WORKSPACE")
        .env_remove("BRIGADE_RUN_TOKEN")
        .output()
        .unwrap()
}
fn ok(root: &Path, args: &[&str]) -> Value {
    let out = cli(root, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
fn review(root: &Path, task: i64) -> Value {
    ok(root, &["review", &task.to_string()])
}
fn merge(root: &Path, task: i64, commit: &str, receipt: &Value) -> Output {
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
fn until<T>(predicate: impl FnMut() -> Option<T>) -> T {
    until_with(predicate, || "condition not met".into())
}
#[track_caller]
fn until_with<T>(mut predicate: impl FnMut() -> Option<T>, diagnostic: impl Fn() -> String) -> T {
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
    fn new() -> Self {
        Self::with_global_config(None)
    }
    fn with_global_config(operator_config: Option<&str>) -> Self {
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
        fixture
    }
    fn state(&self, id: i64, state: &str, ended: bool) -> Value {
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

#[test]
fn inherited_signature_policy_and_target_branch_merge_options_fail_closed() {
    for (config, reason) in [
        (
            "[merge]\n\tverifySignatures = true\n",
            "signed-merge verification",
        ),
        (
            "[branch \"main\"]\n\tmergeOptions = --verify-signatures\n",
            "branch-specific merge options",
        ),
    ] {
        let f = Fixture::with_global_config(Some(config));
        let root = &f.ws.root;
        let base = git::base(&root.join("alpha"), "main").unwrap();
        let id = ok(
            root,
            &["add", "alpha-dev", "Prepare change", "--scope", "demo.txt"],
        )["id"]
            .as_i64()
            .unwrap();
        let refusal = cli(root, &["start", &id.to_string()]);
        let message = String::from_utf8_lossy(&refusal.stderr);
        assert!(
            !refusal.status.success() && message.contains(reason),
            "{message}"
        );
        assert_eq!(git::base(&root.join("alpha"), "main").unwrap(), base);
    }
}

#[test]
fn setup_does_not_connect_repositories_based_on_their_names() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["web", "ios"] {
        let dir = temp.path().join(name);
        fs::create_dir(&dir).unwrap();
        git::git(&dir, &["init", "-b", "main"]).unwrap();
    }
    ok(temp.path(), &["init", "--driver", "demo", "--yes"]);
    let cfg = Workspace::at(temp.path()).unwrap().load().unwrap();
    assert_eq!(cfg.repos.len(), 2);
    assert!(cfg.on_merge.is_empty());
}

#[test]
fn copilot_auto_uses_provider_effort_in_fresh_and_legacy_workspaces() {
    let temp = tempfile::tempdir().unwrap();
    git::git(temp.path(), &["init", "-b", "main"]).unwrap();
    let ws = Workspace::at(temp.path()).unwrap();
    let mut cfg = Settings::propose(&ws, Driver::Copilot).unwrap();
    for profile in [Profile::Fast, Profile::Balanced, Profile::Deep] {
        assert!(cfg
            .route(&Driver::Copilot, &profile)
            .unwrap()
            .effort
            .is_none());
    }
    let routes = cfg.routing.get_mut("copilot").unwrap();
    let deep = routes.get_mut("deep").unwrap();
    deep.effort = Some("high".into());
    let legacy = cfg
        .effective_route(&Driver::Copilot, &Profile::Deep)
        .unwrap();
    assert!(legacy.effort.is_none());
    assert_eq!(legacy.context.as_deref(), Some("long_context"));
    cfg.routing
        .insert("custom".into(), cfg.routing["copilot"].clone());
    let custom = cfg
        .effective_route(&Driver::Custom("custom".into()), &Profile::Deep)
        .unwrap();
    assert_eq!(custom.effort.as_deref(), Some("high"));
    cfg.routing
        .get_mut("copilot")
        .unwrap()
        .get_mut("deep")
        .unwrap()
        .model = "named-model".into();
    let named = cfg
        .effective_route(&Driver::Copilot, &Profile::Deep)
        .unwrap();
    assert_eq!(named.effort.as_deref(), Some("high"));
}

#[test]
fn master_plans_two_runs_operator_takes_over_cancels_and_gates_exact_commit() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let original = git::git(&root.join("alpha"), &["rev-parse", "HEAD"]).unwrap();
    assert!(!cli(root, &["init", "--yes"]).status.success());
    assert_eq!(git::git(&f.ws.dir, &["status", "--porcelain"]).unwrap(), "");
    ok(
        root,
        &[
            "config",
            "set",
            "/on_merge",
            "{notify: {repo: alpha, planner: beta-pm}}",
        ],
    );
    let master = ok(root, &["ask", "Document the planned changes"])["id"]
        .as_i64()
        .unwrap();
    f.state(master, "done", true);
    let board = ok(root, &["status", "--json"]);
    let children = board["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["parent"] == master)
        .collect::<Vec<_>>();
    assert_eq!(children.len(), 2);
    let task = |repo: &str| {
        children.iter().find(|t| t["repo"] == repo).unwrap()["id"]
            .as_i64()
            .unwrap()
    };
    let (approved, obsolete) = (task("alpha"), task("beta"));
    for id in [approved, obsolete] {
        ok(root, &["start", &id.to_string()]);
    }
    let board = ok(root, &["status", "--json"]);
    assert_eq!(board["live"].as_object().unwrap().len(), 2);
    let attach = || Request::Attach {
        task: approved,
        rows: 24,
        cols: 90,
    };
    let lease = call(&f.ws, attach()).unwrap()["lease"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(call(&f.ws, attach())
        .unwrap_err()
        .to_string()
        .contains("keyboard"));
    until(|| {
        call(
            &f.ws,
            Request::Screen {
                task: approved,
                lease: lease.clone(),
                cols: 90,
                rows: 24,
            },
        )
        .unwrap()["screen"]
            .as_str()
            .unwrap()
            .contains("Type `inbox`")
            .then_some(())
    });
    call(
        &f.ws,
        Request::Detach {
            task: approved,
            lease,
        },
    )
    .unwrap();
    ok(
        root,
        &[
            "cancel",
            &obsolete.to_string(),
            "--reason",
            "Changed API contract",
        ],
    );
    f.state(obsolete, "canceled", true);
    assert!(f.ws.tree("beta", obsolete).exists());
    assert!(!cli(root, &["review", &obsolete.to_string()])
        .status
        .success());
    let mut store = Store::open(&f.ws).unwrap();
    let handoff = store
        .message(approved, "alpha-qa", "Please verify this change")
        .unwrap();
    assert!(cli(root, &["attach", "alpha-dev", "--line", "finish"])
        .status
        .success());
    let submitted = f.state(approved, "submitted", true);
    let sha = submitted["sha"].as_str().unwrap();
    assert_ne!(sha, original);
    assert_eq!(
        store.inbox("alpha-qa", Some(handoff - 1)).unwrap()[0].get("published_sha"),
        Some(&Value::Null)
    );
    let first = review(root, approved);
    assert_eq!(first["commit"], sha);
    assert!(Path::new(first["executable"]["path"].as_str().unwrap()).is_absolute());
    assert_eq!(
        first["gate"],
        serde_json::json!(["git", "show", "--check", "--oneline", "HEAD"])
    );
    assert!(!merge(root, approved, &original, &first).status.success());
    // Further worker commits do not replace the already submitted snapshot.
    let worker = f.ws.tree("alpha", approved);
    fs::write(worker.join("demo.txt"), "unsubmitted edit\n").unwrap();
    git::config_commit(&worker, &["demo.txt"], "Later worker commit").unwrap();
    ok(
        root,
        &[
            "config",
            "gate",
            "alpha",
            "--",
            "git",
            "rev-parse",
            "--verify",
            "missing-brigade-ref",
        ],
    );
    let stale = merge(root, approved, sha, &first);
    assert!(
        !stale.status.success()
            && String::from_utf8_lossy(&stale.stderr).contains("stale or mismatched")
    );
    let second = review(root, approved);
    let failed = merge(root, approved, sha, &second);
    assert!(
        !failed.status.success() && String::from_utf8_lossy(&failed.stderr).contains("test gate")
    );
    assert!(!merge(root, approved, sha, &second).status.success());
    let task_record = store.task(approved).unwrap();
    let outcomes = || {
        store
            .model_history(&task_record, "demo", task_record.profile, false)
            .unwrap()["fixture"]
    };
    assert_eq!(outcomes().failures, 1);
    assert_eq!(
        git::git(&root.join("alpha"), &["rev-parse", "HEAD"]).unwrap(),
        original
    );
    ok(
        root,
        &[
            "config",
            "gate",
            "alpha",
            "--",
            "git",
            "show",
            "--check",
            "--oneline",
            "HEAD",
        ],
    );
    // Reverting the gate command does not resurrect the original review.
    assert!(!merge(root, approved, sha, &first).status.success());
    let target = root.join("alpha");
    fs::write(target.join(".git/info/exclude"), "demo.txt\n").unwrap();
    fs::write(target.join("demo.txt"), "my unpublished notes\n").unwrap();
    let refusal = merge(root, approved, sha, &review(root, approved));
    assert!(
        !refusal.status.success()
            && String::from_utf8_lossy(&refusal.stderr).contains("untracked operator path")
    );
    assert_eq!(
        fs::read(target.join("demo.txt")).unwrap(),
        b"my unpublished notes\n"
    );
    f.state(approved, "submitted", true);
    fs::rename(target.join("demo.txt"), root.join("saved-notes.txt")).unwrap();
    let fresh = review(root, approved);
    let result = merge(root, approved, sha, &fresh);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let merged: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!((outcomes().passes, outcomes().failures), (1, 0));
    assert_eq!(
        store.inbox("alpha-qa", Some(handoff - 1)).unwrap()[0]["published_sha"],
        sha
    );
    assert_eq!(
        git::git(&root.join("alpha"), &["rev-parse", "HEAD"]).unwrap(),
        sha
    );
    assert!(fs::read_to_string(root.join("alpha/demo.txt"))
        .unwrap()
        .contains("Document the planned changes"));
    let next = merged["queued"].as_array().unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(
        f.state(next[0].as_i64().unwrap(), "queued", true)["agent"],
        "beta-pm"
    );
    assert!(!merge(root, approved, sha, &fresh).status.success());
    let audit = ok(root, &["events", &approved.to_string()]);
    assert!(audit
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["event"] == "gate.rejected"));
}

#[test]
fn repository_scope_checks_both_sides_of_renames_and_protected_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    git::git(root, &["init", "-b", "main"]).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("outside"), "outside").unwrap();
    git::config_commit(root, &["outside"], "seed").unwrap();
    let base = git::git(root, &["rev-parse", "HEAD"]).unwrap();
    git::git(root, &["mv", "outside", "src/inside"]).unwrap();
    git::git(
        root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@localhost",
            "commit",
            "-m",
            "rename",
        ],
    )
    .unwrap();
    let sha = git::git(root, &["rev-parse", "HEAD"]).unwrap();
    assert!(git::check_scope(root, &base, &sha, "src").is_err());
    assert!(git::check_scope(root, &base, &sha, ".").is_ok());
    let protected = PathBuf::from(".github/hooks");
    fs::create_dir_all(root.join(&protected)).unwrap();
    fs::write(root.join(protected).join("brigade.json"), "{}").unwrap();
    git::config_commit(root, &[".github/hooks/brigade.json"], "policy change").unwrap();
    assert!(git::check_scope(
        root,
        &base,
        &git::git(root, &["rev-parse", "HEAD"]).unwrap(),
        "."
    )
    .is_err());
    git::git(root, &["rm", ".github/hooks/brigade.json"]).unwrap();
    git::git(
        root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@localhost",
            "commit",
            "-m",
            "remove protected change",
        ],
    )
    .unwrap();
    // The final tree no longer contains that file, but fast-forwarding would publish it in history.
    assert!(git::check_scope(
        root,
        &base,
        &git::git(root, &["rev-parse", "HEAD"]).unwrap(),
        "."
    )
    .is_err());
}

fn merge_waiting_in_gate(f: &Fixture) -> (i64, String, PathBuf, Child) {
    let root = &f.ws.root;
    let task = ok(
        root,
        &["add", "alpha-dev", "Demo edit", "--scope", "demo.txt"],
    )["id"]
        .as_i64()
        .unwrap();
    let exe = std::env::current_exe().unwrap();
    let flag = root.join("gate-started");
    ok(
        root,
        &[
            "config",
            "gate",
            "alpha",
            "--",
            exe.to_str().unwrap(),
            "--ignored",
            "--exact",
            "slow_gate_fixture",
            "--skip",
            flag.to_str().unwrap(),
        ],
    );
    ok(root, &["start", &task.to_string()]);
    assert!(
        cli(root, &["attach", &task.to_string(), "--line", "finish"])
            .status
            .success()
    );
    let sha = f.state(task, "submitted", true)["sha"]
        .as_str()
        .unwrap()
        .to_owned();
    let receipt = review(root, task);
    let mut merge = Command::new(BIN)
        .arg("-w")
        .arg(root)
        .args([
            "merge",
            &task.to_string(),
            "--commit",
            &sha,
            "--review",
            receipt["review"].as_str().unwrap(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    until(|| {
        assert!(
            merge.try_wait().unwrap().is_none(),
            "gate exited before fixture signaled"
        );
        flag.is_file().then_some(())
    });
    (task, sha, flag, merge)
}

#[test]
fn cancel_during_gate_blocks_merge_and_retains_work() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let base = git::base(&root.join("alpha"), "main").unwrap();
    let (task, _, _, mut merge) = merge_waiting_in_gate(&f);
    ok(
        root,
        &["cancel", &task.to_string(), "--reason", "Contract replaced"],
    );
    assert!(!until(|| merge.try_wait().unwrap()).success());
    f.state(task, "canceled", true);
    assert_eq!(
        git::git(&root.join("alpha"), &["rev-parse", "HEAD"]).unwrap(),
        base
    );
    assert!(f.ws.tree("alpha", task).join("demo.txt").is_file());
    assert!(!ok(root, &["status", "--json"])["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["parent"] == task));
}

#[test]
fn a_branch_switch_during_testing_leaves_the_submission_retryable() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let target = root.join("alpha");
    let base = git::base(&target, "main").unwrap();
    let (task, sha, flag, mut child) = merge_waiting_in_gate(&f);
    git::git(&target, &["switch", "-c", "operator-work"]).unwrap();
    fs::write(flag.with_extension("finish"), "finish").unwrap();
    assert!(!until(|| child.try_wait().unwrap()).success());
    f.state(task, "submitted", true);
    assert_eq!(git::base(&target, "main").unwrap(), base);
    assert!(git::git(&target, &["cat-file", "-e", &sha]).is_err());
    git::git(&target, &["switch", "main"]).unwrap();
    let result = merge(root, task, &sha, &review(root, task));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(git::base(&target, "main").unwrap(), sha);
}

#[test]
#[ignore = "test gate executable launched by the cancellation and branch-switch tests"]
fn slow_gate_fixture() {
    let marker = std::env::args()
        .skip_while(|s| s != "--skip")
        .nth(1)
        .unwrap();
    let finish = Path::new(&marker).with_extension("finish");
    fs::write(marker, "running").unwrap();
    until(|| finish.is_file().then_some(()));
}

#[test]
fn concurrent_approvals_for_one_base_publish_only_one_commit() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let mut plans = Vec::new();
    for title in [
        "First independently reviewed change",
        "Second independently reviewed change",
    ] {
        let id = ok(root, &["add", "alpha-dev", title, "--scope", "demo.txt"])["id"]
            .as_i64()
            .unwrap();
        ok(root, &["start", &id.to_string()]);
        assert!(cli(root, &["attach", &id.to_string(), "--line", "finish"])
            .status
            .success());
        f.state(id, "submitted", true);
        plans.push((id, review(root, id)));
    }
    assert_eq!(plans[0].1["base"], plans[1].1["base"]);
    assert_ne!(plans[0].1["commit"], plans[1].1["commit"]);
    let winners = thread::scope(|scope| {
        let merges = plans
            .iter()
            .map(|(id, plan)| {
                scope.spawn(move || {
                    let sha = plan["commit"].as_str().unwrap();
                    let result = merge(root, *id, sha, plan);
                    if result.status.success() {
                        Some(sha)
                    } else {
                        assert!(
                            String::from_utf8_lossy(&result.stderr).contains("target moved"),
                            "{}",
                            String::from_utf8_lossy(&result.stderr)
                        );
                        None
                    }
                })
            })
            .collect::<Vec<_>>();
        merges
            .into_iter()
            .filter_map(|job| job.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(winners.len(), 1);
    assert_eq!(git::base(&root.join("alpha"), "main").unwrap(), winners[0]);
}

#[test]
fn a_board_larger_than_a_local_socket_buffer_is_returned_in_full() {
    let f = Fixture::new();
    let title = "Long read-only status description. ".repeat(185);
    for _ in 0..8 {
        ok(
            &f.ws.root,
            &["add", "alpha-dev", &title, "--scope", "demo.txt"],
        );
    }
    for _ in 0..4 {
        let board = ok(&f.ws.root, &["status", "--json"]);
        assert_eq!(board["tasks"].as_array().unwrap().len(), 8);
        assert!(board["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["title"] == title));
    }
}

#[test]
fn release_requires_finished_independent_passes_on_the_actual_merged_head() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let mut db = Store::open(&f.ws).unwrap();
    let sha = git::base(&root.join("alpha"), "main").unwrap();
    let dev = ok(
        root,
        &["add", "alpha-dev", "Build feature", "--scope", "demo.txt"],
    )["id"]
        .as_i64()
        .unwrap();
    db.change(
        dev,
        &[State::Queued],
        State::Merged,
        "fixture publication",
        Some(&sha),
    )
    .unwrap();
    let release = || cli(root, &["release-check", "alpha", "--commit", &sha]);
    assert!(!release().status.success());
    assert!(
        !cli(root, &["add", "alpha-qa", "Verify", "--scope", "read-only"])
            .status
            .success()
    );
    for (outcome, ready) in [
        (QaOutcome::Fail, false),
        (QaOutcome::Blocked, false),
        (QaOutcome::Pass, true),
    ] {
        let qa = ok(root, &["add", "alpha-qa", "Assess released revision"])["id"]
            .as_i64()
            .unwrap();
        ok(root, &["start", &qa.to_string()]);
        let task = db.task(qa).unwrap();
        assert!(db
            .qa_verdict(&task, dev, "wrong", outcome, "observations")
            .is_err());
        db.qa_verdict(
            &task,
            dev,
            &sha,
            outcome,
            "observations from the independent check",
        )
        .unwrap();
        assert!(
            !release().status.success(),
            "a running QA task cannot sign off"
        );
        assert!(db
            .qa_verdict(&task, dev, &sha, QaOutcome::Pass, "second verdict")
            .is_err());
        assert!(cli(root, &["attach", &qa.to_string(), "--line", "finish"])
            .status
            .success());
        f.state(qa, "done", true);
        assert_eq!(release().status.success(), ready);
    }
    git::git(
        &root.join("alpha"),
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Different candidate",
        ],
    )
    .unwrap();
    assert!(
        !release().status.success(),
        "old approval must not release an old branch head"
    );
    let now = git::base(&root.join("alpha"), "main").unwrap();
    assert!(!cli(root, &["release-check", "alpha", "--commit", &now])
        .status
        .success());
}

fn add(root: &Path, agent: &str, title: &str) -> i64 {
    ok(root, &["add", agent, title])["id"].as_i64().unwrap()
}
impl Fixture {
    /// Run agents of one harness with a function of this test binary, or any other program.
    fn harness(&self, name: &str, agents: &[&str], args: &[&str], model: &str) {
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
    fn merged(&self, title: &str) -> (i64, String) {
        let root = &self.ws.root;
        let id = ok(root, &["add", "alpha-dev", title, "--scope", "demo.txt"])["id"]
            .as_i64()
            .unwrap();
        ok(root, &["start", &id.to_string()]);
        self.finish(id, "submitted");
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
    fn finish(&self, id: i64, state: &str) {
        let line = cli(
            &self.ws.root,
            &["attach", &id.to_string(), "--line", "finish"],
        );
        assert!(line.status.success());
        self.state(id, state, true);
    }
}

#[test]
fn the_most_recent_verdict_decides_a_release_and_the_board_shows_it() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let mut db = Store::open(&f.ws).unwrap();
    let (dev, sha) = f.merged("Build feature");
    let (first, second) = (
        add(root, "alpha-qa", "Assessment that was planned first"),
        add(root, "alpha-qa", "Assessment that was planned second"),
    );
    let mut judge = |id: i64, outcome, evidence| {
        ok(root, &["start", &id.to_string()]);
        let task = db.task(id).unwrap();
        db.qa_verdict(&task, dev, &sha, outcome, evidence).unwrap();
        f.finish(id, "done");
        cli(root, &["release-check", "alpha", "--commit", &sha])
    };
    assert!(judge(second, QaOutcome::Pass, "no fault found")
        .status
        .success());
    let denied = judge(first, QaOutcome::Fail, "data loss reproduced");
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("release denied"));
    let text = String::from_utf8(cli(root, &["status"]).stdout).unwrap();
    assert!(
        text.contains("QA FAIL") && text.contains("QA pass"),
        "{text}"
    );
    let board = ok(root, &["status", "--json"]);
    let task = board["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == first)
        .unwrap();
    assert_eq!(
        (&task["verdict"], &task["model"], &task["state"]),
        (&"fail".into(), &"fixture".into(), &"done".into())
    );
    // The merge was not a success for the model that wrote the rejected code.
    let task = db.task(dev).unwrap();
    let history = db.model_history(&task, "demo", task.profile, true).unwrap()["fixture"];
    assert_eq!((history.passes, history.failures), (0, 1));
}

#[test]
fn qa_cannot_approve_files_that_it_changed() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let (dev, sha) = f.merged("Build feature");
    f.harness(
        "editing-qa",
        &["alpha-qa"],
        &["--ignored", "--exact", "editing_qa_fixture", "--nocapture"],
        "m",
    );
    let qa = add(root, "alpha-qa", &format!("source={dev}"));
    ok(root, &["start", &qa.to_string()]);
    f.state(qa, "done", true);
    let events = ok(root, &["events", &qa.to_string()]).to_string();
    assert_eq!(
        events
            .matches("the tested files are not the submitted files")
            .count(),
        2,
        "{events}"
    );
    // The agent restored the files, so its last verdict is about the submitted commit.
    ok(root, &["release-check", "alpha", "--commit", &sha]);
}
#[test]
#[ignore = "QA agent launched by qa_cannot_approve_files_that_it_changed"]
fn editing_qa_fixture() {
    let ws = workspace_from_env().unwrap();
    let tool = |t| call(&ws, Request::Tool { call: t });
    let brief = tool(Tool::TaskBrief {}).unwrap();
    let source_task = brief["task"]["title"].as_str().unwrap()["source=".len()..]
        .parse()
        .unwrap();
    let commit = brief["task"]["base"].as_str().unwrap().to_owned();
    let pass = || {
        tool(Tool::QaVerdict {
            source_task,
            commit: commit.clone(),
            outcome: QaOutcome::Pass,
            evidence: "my tests pass".into(),
        })
    };
    let original = fs::read("demo.txt").unwrap();
    fs::write("demo.txt", "changed until my test passes\n").unwrap();
    assert!(pass().is_err());
    git::config_commit(Path::new("."), &["demo.txt"], "Hide the edit in a commit").unwrap();
    assert!(pass().is_err());
    fs::write("demo.txt", original).unwrap();
    pass().unwrap();
    tool(Tool::TaskSubmit {}).unwrap();
}

#[test]
fn failed_starts_are_not_evidence_against_a_model() {
    let f = Fixture::new();
    let root = &f.ws.root;
    // This program ends before it uses Brigade, like a provider with an expired login.
    f.harness(
        "ranked",
        &["alpha-dev"],
        &["--exact", "no_such_test", "{model}"],
        "auto",
    );
    let catalog = root.join("catalog.yaml");
    let write = |agent: &str| {
        fs::write(&catalog, format!("models:\n  only: {{capability: deep, input_aic_per_million: 10, output_aic_per_million: 10}}\nworkload_estimates:\n  {agent}: {{tokens: {{input: 5000, output: 500}}, samples: 1, source: earlier run}}\n")).unwrap();
        cli(
            root,
            &["config", "catalog", "ranked", catalog.to_str().unwrap()],
        )
    };
    let unknown = write("alpha-develper");
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("alpha-develper"));
    assert!(write("alpha-dev").status.success());
    let ended = |id: i64| {
        until(|| {
            let board = ok(root, &["status", "--json"]);
            let task = &board["tasks"][0];
            (task["id"] == id
                && task["state"] == "failed"
                && board["live"].get(id.to_string()).is_none())
            .then_some(())
        })
    };
    for _ in 0..4 {
        let id = add(root, "alpha-dev", "Build the search page");
        ok(root, &["start", &id.to_string()]);
        ended(id);
    }
    // Runs that did use Brigade and then stopped are evidence, until the operator says otherwise.
    f.harness(
        "ranked",
        &["alpha-dev"],
        &[
            "--ignored",
            "--exact",
            "selected_model_fixture",
            "--nocapture",
            "{model}",
        ],
        "auto",
    );
    let runs: Vec<_> = (0..3)
        .map(|_| {
            let id = add(root, "alpha-dev", "Build it, but exits before submission");
            ok(root, &["start", &id.to_string()]);
            ended(id);
            id
        })
        .collect();
    let next = add(root, "alpha-dev", "Build the search page").to_string();
    let decision = || ok(root, &["route", &next])["decision"].clone();
    assert_eq!(decision()["candidates"][0]["history"]["failures"], 3);
    assert!(decision()["route"].is_null());
    ok(root, &["feedback", &runs[0].to_string(), "ignore"]);
    assert_eq!(decision()["candidates"][0]["history"]["failures"], 2);
    assert_eq!(decision()["route"]["model"], "only");
}

#[test]
fn a_run_stops_at_its_credit_limit_and_no_new_work_starts_above_the_others() {
    let f = Fixture::new();
    let root = &f.ws.root;
    f.harness(
        "metered",
        &["alpha-dev", "beta-dev"],
        &[
            "--ignored",
            "--exact",
            "metered_agent_fixture",
            "--nocapture",
        ],
        "m",
    );
    ok(
        root,
        &[
            "config",
            "set",
            "/limits",
            "{run_aic: 5, goal_aic: 8, day_aic: 9}",
        ],
    );
    let first = add(root, "alpha-dev", "Spend");
    ok(root, &["start", &first.to_string()]);
    f.state(first, "canceled", true);
    let events = ok(root, &["events", &first.to_string()]).to_string();
    assert!(
        events.contains("credit limit reached: 6.0 of 5 AIC"),
        "{events}"
    );
    let board = ok(root, &["status", "--json"]);
    assert_eq!(
        (&board["tasks"][0]["aic"], &board["day_aic"]),
        (&6.0.into(), &6.0.into())
    );
    let second = add(root, "beta-dev", "Spend");
    ok(root, &["start", &second.to_string()]);
    f.state(second, "canceled", true);
    let third = add(root, "alpha-dev", "Spend").to_string();
    let refused = cli(root, &["start", &third]);
    let text = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && text.contains("last 24 hours"),
        "{text}"
    );
}
#[test]
#[ignore = "agent launched by a_run_stops_at_its_credit_limit_and_no_new_work_starts_above_the_others"]
fn metered_agent_fixture() {
    let ws = workspace_from_env().unwrap();
    for aic in [1, 3, 6, 6, 6] {
        let usage = brigade_runtime::ipc::Usage {
            nano_aiu: aic * 1_000_000_000,
            ..Default::default()
        };
        let call_ = brigade_runtime::ipc::HookCall {
            event: "status".into(),
            usage: Some(usage),
            ..Default::default()
        };
        let line = call(&ws, Request::Hook { call: call_ }).unwrap()["line"].clone();
        assert!(line.as_str().unwrap().contains("of 5 AIC"));
        thread::sleep(Duration::from_millis(50));
    }
    thread::sleep(Duration::from_secs(30));
}

#[test]
fn doctor_names_each_problem_and_its_solution() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let healthy = cli(root, &["doctor"]);
    assert!(
        healthy.status.success(),
        "{}",
        String::from_utf8_lossy(&healthy.stdout)
    );
    ok(root, &["config", "set", "/repos/alpha/gate", "[]"]);
    ok(
        root,
        &[
            "config",
            "set",
            "/permissions",
            "{alpha-dev: {sandbox: false}}",
        ],
    );
    git::git(
        &root.join("beta"),
        &["config", "core.sparseCheckout", "true"],
    )
    .unwrap();
    let report = cli(root, &["doctor", "--json"]);
    assert!(!report.status.success());
    let found: Value = serde_json::from_slice(&report.stdout).unwrap();
    let has = |level: &str, text: &str| {
        found
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["level"] == level && f["detail"].as_str().unwrap().contains(text))
    };
    assert!(has("problem", "brigade config gate alpha"), "{found}");
    assert!(has("problem", "sparse-checkout"), "{found}");
    assert!(has("warning", "alpha-dev"), "{found}");
}

#[test]
fn an_inactive_catalog_is_reported() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let catalog = root.join("catalog.yaml");
    fs::write(&catalog, "models:\n  named: {capability: deep, input_aic_per_million: 1, output_aic_per_million: 1}\n").unwrap();
    let install = || {
        cli(
            root,
            &["config", "catalog", "copilot", catalog.to_str().unwrap()],
        )
    };
    assert!(install().stderr.is_empty());
    ok(
        root,
        &[
            "config",
            "set",
            "/routing/copilot/deep/model",
            "pinned-model",
        ],
    );
    let warned = install();
    assert!(warned.status.success());
    let text = String::from_utf8_lossy(&warned.stderr);
    assert!(
        text.contains("\"deep\"") && text.contains("pinned-model"),
        "{text}"
    );
}

#[test]
fn adaptive_routing_learns_from_outcomes_and_preserves_the_dispatched_choice() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let mut cfg = call(&f.ws, Request::Config).unwrap();
    cfg["harnesses"]["ranked"] = serde_json::json!({"program":std::env::current_exe().unwrap(),
        "args":["--ignored","--exact","selected_model_fixture","--nocapture","{model}"]});
    cfg["routing"]["ranked"] = serde_json::json!({"fast":{"model":"auto"},"balanced":{"model":"auto"},
        "deep":{"model":"auto","context":"long_context"}});
    cfg["agents"]["alpha-qa"]["driver"] = "ranked".into();
    call(
        &f.ws,
        Request::Apply {
            settings: Box::new(serde_json::from_value(cfg).unwrap()),
        },
    )
    .unwrap();
    let catalog = root.join("catalog.yaml");
    fs::write(&catalog,"models:\n  swift: {capability: fast, input_aic_per_million: 10, output_aic_per_million: 10}\n  thorough: {capability: deep, input_aic_per_million: 11, output_aic_per_million: 11, long_context: true}\n").unwrap();
    ok(
        root,
        &["config", "catalog", "ranked", catalog.to_str().unwrap()],
    );
    let queue = |title| {
        ok(root, &["add", "alpha-qa", title])["id"]
            .as_i64()
            .unwrap()
    };
    let route = |id: i64| ok(root, &["route", &id.to_string()]);
    let first = queue("Check spelling; fixture exits before submission");
    let next = queue("Check spelling in README");
    let hard = queue("Verify rollback across repositories");
    let preview = route(first);
    assert_eq!(preview["source"], "preview");
    assert_eq!(preview["decision"]["route"]["model"], "swift");
    assert_eq!(route(hard)["decision"]["route"]["model"], "thorough");
    assert!(ok(root, &["status", "--json"])["live"]
        .as_object()
        .unwrap()
        .is_empty());
    ok(root, &["start", &first.to_string()]);
    until(|| {
        let board = ok(root, &["status", "--json"]);
        board["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| {
                t["id"] == first
                    && t["state"] == "failed"
                    && board["live"].get(first.to_string()).is_none()
            })
            .then_some(())
    });
    let preview = route(next);
    assert_eq!(preview["decision"]["route"]["model"], "thorough");
    assert_eq!(
        preview["decision"]["candidates"][1]["history"]["failures"],
        1
    );
    let launch = ok(root, &["start", &next.to_string()]);
    assert_eq!(launch["route"]["model"], "thorough");
    f.state(next, "done", true);
    let recorded = route(next);
    assert_eq!(recorded["source"], "recorded");
    assert_eq!(recorded["decision"], preview["decision"]);
    ok(root, &["feedback", &first.to_string(), "pass"]);
    let fresh = queue("Check spelling in the guide");
    assert_eq!(route(fresh)["decision"]["route"]["model"], "swift");
    ok(
        root,
        &[
            "config",
            "set",
            "/model_selection/ranked/max_estimated_aic",
            "0",
        ],
    );
    let blocked = cli(root, &["start", &fresh.to_string()]);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("remains queued"));
    assert!(!f.ws.tree("alpha", fresh).exists());
    assert!(route(fresh)["decision"]["route"].is_null());
    assert_eq!(route(next), recorded);
    ok(
        root,
        &["config", "set", "/routing/ranked/fast/model", "pinned"],
    );
    assert_eq!(route(fresh)["decision"]["route"]["model"], "pinned");
}

#[test]
#[ignore = "managed model argument probe launched by adaptive_routing_learns_from_outcomes_and_preserves_the_dispatched_choice"]
fn selected_model_fixture() {
    let ws = workspace_from_env().unwrap();
    let brief = call(
        &ws,
        Request::Tool {
            call: Tool::TaskBrief {},
        },
    )
    .unwrap();
    let argument = std::env::args().next_back().unwrap();
    assert_eq!(brief["route"]["model"], argument);
    if !brief["task"]["title"]
        .as_str()
        .unwrap()
        .contains("exits before submission")
    {
        call(
            &ws,
            Request::Tool {
                call: Tool::TaskSubmit {},
            },
        )
        .unwrap();
    }
}

#[test]
fn custom_harness_is_scoped_and_can_query_knowledge() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let mut cfg = call(&f.ws, Request::Config).unwrap();
    cfg["harnesses"]["probe"] = serde_json::json!({"program":std::env::current_exe().unwrap(),
        "args":["--ignored","--exact","agent_contract_fixture","--nocapture"]});
    cfg["routing"]["probe"] = cfg["routing"]["demo"].clone();
    cfg["agents"]["alpha-qa"]["driver"] = "probe".into();
    call(
        &f.ws,
        Request::Apply {
            settings: Box::new(serde_json::from_value(cfg).unwrap()),
        },
    )
    .unwrap();
    let task = ok(root, &["add", "alpha-qa", "Exercise agent API"])["id"]
        .as_i64()
        .unwrap();
    ok(root, &["start", &task.to_string()]);
    f.state(task, "done", true);
    let audit = ok(root, &["events", &task.to_string()]);
    assert!(audit
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["event"] == "policy.denied"));
    assert!(audit
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["event"] == "message.sent"));
    let proposals = ok(root, &["knowledge", "proposals"]);
    assert!(ok(root, &["knowledge", "search", "nightly"])
        .as_array()
        .unwrap()
        .is_empty());
    ok(
        root,
        &["knowledge", "accept", proposals[0]["id"].as_str().unwrap()],
    );
    assert_eq!(
        ok(root, &["knowledge", "search", "nightly"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(git::git(&f.ws.dir, &["status", "--porcelain"]).unwrap(), "");
}
#[test]
#[ignore = "managed test harness launched by custom_harness_is_scoped_and_can_query_knowledge"]
fn agent_contract_fixture() {
    let ws = workspace_from_env().unwrap();
    assert!(call(&ws, Request::Config)
        .unwrap_err()
        .to_string()
        .contains("operator-only"));
    let search = call(
        &ws,
        Request::Tool {
            call: Tool::KnowledgeSearch {
                query: "decisions".into(),
            },
        },
    )
    .unwrap();
    assert!(search
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["path"].as_str().unwrap().ends_with("workspace.md")));
    assert!(call(
        &ws,
        Request::Tool {
            call: Tool::MessageSend {
                to: "beta-dev".into(),
                body: "QA note".into()
            }
        }
    )
    .is_err());
    call(
        &ws,
        Request::Tool {
            call: Tool::MessageSend {
                to: "alpha-dev".into(),
                body: "QA note".into(),
            },
        },
    )
    .unwrap();
    call(
        &ws,
        Request::Tool {
            call: Tool::KnowledgePropose {
                title: "Test cadence".into(),
                body: "Run the integration suite nightly.".into(),
            },
        },
    )
    .unwrap();
    call(
        &ws,
        Request::Tool {
            call: Tool::TaskSubmit {},
        },
    )
    .unwrap();
}
