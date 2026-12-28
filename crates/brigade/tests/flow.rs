//! What happens to a change between its submission and its merge, with automatic offline agents.
mod common;
use brigade_core::git;
use brigade_runtime::ipc::{call, workspace_from_env, Request, Tool};
use common::*;
use serde_json::{json, Value};
use std::{fs, path::Path, thread, time::Duration};

/// A team that works without typing. Titles tell the developer what to write, and QA rejects every
/// file that contains the word "bug".
fn team(autostart: &str) -> Fixture {
    let f = Fixture::new();
    let mut cfg = call(&f.ws, Request::Config).unwrap();
    let mut second = cfg["agents"]["alpha-dev"].clone();
    second["contacts"] = json!(["master"]);
    cfg["agents"]["alpha-dev2"] = second;
    let settings = Box::new(serde_json::from_value(cfg).unwrap());
    call(&f.ws, Request::Apply { settings }).unwrap();
    f.harness(
        "robot",
        &["alpha-dev", "alpha-dev2", "alpha-qa"],
        &["--ignored", "--exact", "robot_fixture", "--nocapture"],
        "m",
    );
    f.flow("before_merge", autostart);
    f
}
#[test]
#[ignore = "agent launched by the tests in this file"]
fn robot_fixture() {
    let ws = workspace_from_env().unwrap();
    let tool = |t| call(&ws, Request::Tool { call: t }).unwrap();
    let brief = tool(Tool::TaskBrief {});
    let title = brief["task"]["title"].as_str().unwrap();
    let submit = || tool(Tool::TaskSubmit {});
    if brief["role"] == "qa" {
        let files = fs::read_dir(".").unwrap().flatten();
        let text: String = files
            .filter(|f| f.path().extension().is_some_and(|e| e == "txt"))
            .map(|f| fs::read_to_string(f.path()).unwrap())
            .collect();
        let outcome = match () {
            () if text.contains("unclear") && !title.contains("again") => "blocked",
            () if text.contains("bug") => "fail",
            () => "pass",
        };
        tool(Tool::QaVerdict {
            source_task: None,
            commit: None,
            outcome: serde_json::from_value(outcome.into()).unwrap(),
            evidence: format!("Expected no bug. Read: {text}"),
        });
        submit();
        return;
    }
    if title.starts_with("Stop once") && !Path::new("half.txt").exists() {
        fs::write("half.txt", "unfinished\n").unwrap();
        return;
    }
    // The bridge exports the commit, so submit through it like a real harness.
    let order = title.rsplit("write ").next().unwrap();
    let (file, mut text) = order.split_once(' ').unwrap();
    if title.starts_with("Correct task") {
        assert!(title.contains("What went wrong:"));
        if git::git(Path::new("."), &["rev-parse", "refs/brigade/previous"]).is_ok() {
            // Keep the newer work and add the earlier change to it.
            let old = git::git(
                Path::new("."),
                &["show", &format!("refs/brigade/previous:{file}")],
            );
            let now = fs::read_to_string(file).unwrap();
            fs::write(file, format!("{now}{}\n", old.unwrap())).unwrap();
        } else {
            let rejected = fs::read_to_string(file).unwrap();
            assert!(rejected.starts_with(text), "the rejected work is missing");
            text = if text.contains("hopeless") {
                "hopeless bug"
            } else {
                "good"
            };
            fs::write(
                file,
                format!("{text} after {rejected}").replace(" after bug", ""),
            )
            .unwrap();
        }
    } else {
        fs::write(file, format!("{text}\n")).unwrap();
    }
    if Path::new("half.txt").exists() {
        assert!(brief["context"]
            .as_str()
            .unwrap()
            .contains("still in your checkout"));
        fs::remove_file("half.txt").unwrap();
    }
    git::config_commit(Path::new("."), &[file], "Robot change").unwrap();
    let mut bridge = std::process::Command::new(BIN)
        .arg("mcp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let ask = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"task_submit","arguments":{}}});
    std::io::Write::write_all(
        &mut bridge.stdin.take().unwrap(),
        format!("{ask}\n").as_bytes(),
    )
    .unwrap();
    let reply = bridge.wait_with_output().unwrap();
    let reply = String::from_utf8(reply.stdout).unwrap();
    assert!(reply.contains("submitted"), "{reply}");
}

impl Fixture {
    fn card(&self, id: i64) -> Value {
        let board = call(&self.ws, Request::Status).unwrap();
        let tasks = board["tasks"].as_array().unwrap();
        tasks.iter().find(|t| t["id"] == id).unwrap().clone()
    }
    #[track_caller]
    fn stage(&self, id: i64, stage: &str) -> Value {
        until_with(
            || Some(self.card(id)).filter(|c| c["stage"] == stage),
            || {
                let board = call(&self.ws, Request::Status).unwrap();
                let rows = board["tasks"].as_array().unwrap().iter();
                let rows = rows.map(|t| {
                    format!(
                        "{} {} {} {} {} | {}",
                        t["id"],
                        t["agent"],
                        t["state"],
                        t["stage"],
                        t["needs_you"],
                        t["title"].to_string().chars().take(60).collect::<String>()
                    )
                });
                format!(
                    "expected task {id} at {stage:?}\n{}",
                    rows.collect::<Vec<_>>().join("\n")
                )
            },
        )
    }
    fn order(&self, agent: &str, order: &str, scope: &str, more: &[&str]) -> i64 {
        let args = [&["add", agent, order, "--scope", scope], more].concat();
        ok(&self.ws.root, &args)["id"].as_i64().unwrap()
    }
    fn begin(&self, id: i64) {
        ok(&self.ws.root, &["start", &id.to_string()]);
    }
    fn approve(&self, id: i64) -> std::process::Output {
        let sha = self.card(id)["sha"].as_str().unwrap().to_owned();
        merge(&self.ws.root, id, &sha, &review(&self.ws.root, id))
    }
    fn main(&self, file: &str) -> Option<String> {
        let show = git::git(
            &self.ws.root.join("alpha"),
            &["show", &format!("main:{file}")],
        );
        show.ok()
    }
    /// The task that corrects `id`.
    fn correction(&self, id: i64) -> i64 {
        let stage = until(|| {
            let card = self.card(id);
            let stage = card["stage"].as_str()?.to_owned();
            stage.strip_prefix("corrected by task ")?.parse().ok()
        });
        stage
    }
    fn events(&self, id: i64) -> String {
        call(&self.ws, Request::Events { task: id })
            .unwrap()
            .to_string()
    }
}

#[test]
fn a_planted_bug_returns_to_the_developer_and_never_reaches_main() {
    let f = team("qa_and_fixes");
    let first = f.order("alpha-dev", "write demo.txt bug", "demo.txt", &[]);
    f.begin(first);
    let second = f.correction(first);
    assert_eq!(f.card(first)["state"], "rejected");
    assert!(f.events(first).contains("alpha-qa"), "{}", f.events(first));
    let ready = f.stage(second, "ready to merge");
    assert_eq!(f.main("demo.txt"), None);
    assert!(ready["needs_you"]
        .as_str()
        .unwrap()
        .starts_with("approve the merge"));
    assert_eq!(ready["after"], json!([]));
    let merged = f.approve(second);
    assert!(
        merged.status.success(),
        "{}",
        String::from_utf8_lossy(&merged.stderr)
    );
    assert_eq!(f.main("demo.txt").as_deref(), Some("good"));
    let head = git::base(&f.ws.root.join("alpha"), "main").unwrap();
    // The verdict before the merge is about the same commit, so it also proves the release.
    ok(&f.ws.root, &["release-check", "alpha", "--commit", &head]);
}

#[test]
fn a_merge_needs_a_qa_pass_even_if_the_operator_starts_each_step() {
    let f = team("off");
    let dev = f.order("alpha-dev", "write demo.txt good", "demo.txt", &[]);
    f.begin(dev);
    f.state(dev, "submitted", true);
    let refused = f.approve(dev);
    let text = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && text.contains("missing QA verdict"),
        "{text}"
    );
    // Brigade planned the QA task, but it does not start it.
    let board = call(&f.ws, Request::Status).unwrap();
    let qa = board["tasks"][0].clone();
    assert_eq!(
        (&qa["agent"], &qa["state"]),
        (&json!("alpha-qa"), &json!("queued"))
    );
    assert_eq!(qa["link"], json!({"relation":"verifies","task":dev}));
    f.begin(qa["id"].as_i64().unwrap());
    f.stage(dev, "ready to merge");
    assert!(f.approve(dev).status.success());
}

#[test]
fn failed_tests_return_work_before_qa_spends_credits() {
    let f = team("qa_and_fixes");
    ok(
        &f.ws.root,
        &[
            "config", "gate", "alpha", "--", "grep", "-q", "good", "demo.txt",
        ],
    );
    let first = f.order("alpha-dev", "write demo.txt poor", "demo.txt", &[]);
    f.begin(first);
    let second = f.correction(first);
    f.stage(second, "ready to merge");
    let board = call(&f.ws, Request::Status).unwrap();
    let checks: Vec<_> = board["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["agent"] == "alpha-qa")
        .collect();
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!(checks[0]["link"]["task"], second);
    assert!(f.events(first).contains("test gate"));
}

#[test]
fn hopeless_work_stops_after_two_corrections_and_asks_the_operator() {
    let f = team("qa_and_fixes");
    let first = f.order("alpha-dev", "write demo.txt hopeless bug", "demo.txt", &[]);
    f.begin(first);
    let third = f.correction(f.correction(first));
    let card = f.stage(third, "rejected");
    assert!(card["needs_you"]
        .as_str()
        .unwrap()
        .contains("decide about rejected work"));
    assert_eq!(card["profile"], "deep");
    assert_eq!(f.main("demo.txt"), None);
}

#[test]
fn work_waits_for_the_tasks_it_needs() {
    let f = team("off");
    let api = f.order("alpha-dev", "write demo.txt good", "demo.txt", &[]);
    let after = api.to_string();
    let client = f.order(
        "alpha-dev2",
        "write client.txt good",
        "client.txt",
        &["--after", &after],
    );
    let stage = format!("waits for task {api} (alpha-dev)");
    assert_eq!(f.card(client)["stage"], stage.as_str());
    let early = cli(&f.ws.root, &["start", &client.to_string()]);
    assert!(String::from_utf8_lossy(&early.stderr).contains("waits for"));
    f.flow("off", "off");
    f.begin(api);
    f.state(api, "submitted", true);
    assert!(f.approve(api).status.success());
    f.begin(client);
    f.state(client, "submitted", true);
    // A task that needs canceled work is canceled too.
    let lost = f.order("alpha-dev", "write demo.txt later", "demo.txt", &[]);
    let needs = lost.to_string();
    let never = f.order(
        "alpha-dev2",
        "write client.txt later",
        "client.txt",
        &["--after", &needs],
    );
    f.flow("off", "qa_and_fixes");
    ok(
        &f.ws.root,
        &["cancel", &needs, "--reason", "The plan changed"],
    );
    f.state(never, "canceled", false);
    assert!(f.events(never).contains("no longer needed"));
}

#[test]
fn qa_that_a_planner_puts_after_its_developer_starts_at_the_submission() {
    let f = team("qa_and_fixes");
    let dev = f.order("alpha-dev", "write demo.txt good", "demo.txt", &[]);
    let id = dev.to_string();
    // Planners write both forms: "after" alone, and "after" together with "verifies".
    let qa = f.order(
        "alpha-qa",
        "Check the feature",
        ".",
        &["--after", &id, "--verifies", &id],
    );
    f.begin(dev);
    f.stage(dev, "ready to merge");
    assert_eq!(f.card(qa)["verdict"], "pass");
    assert!(f.approve(dev).status.success());
    let next = f.order("alpha-dev", "write demo.txt better", "demo.txt", &[]);
    let id = next.to_string();
    // Only a real circle remains: the check waits for work that waits for the checked change.
    let later = f.order(
        "alpha-dev2",
        "write two.txt good",
        "two.txt",
        &["--after", &id],
    );
    let needs = later.to_string();
    f.order(
        "alpha-qa",
        "Check it",
        ".",
        &["--after", &needs, "--verifies", &id],
    );
    f.begin(next);
    let card = until(|| Some(f.card(next)).filter(|c| c["needs_you"].is_string()));
    let text = card["needs_you"].as_str().unwrap();
    assert!(text.contains("wait for each other"), "{text}");
}

#[test]
fn parallel_changes_in_one_repository_both_land() {
    let f = team("qa_and_fixes");
    let one = f.order("alpha-dev", "write one.txt good", "one.txt", &[]);
    let two = f.order("alpha-dev2", "write two.txt good", "two.txt", &[]);
    f.begin(one);
    f.begin(two);
    f.stage(one, "ready to merge");
    f.stage(two, "ready to merge");
    let before = f.card(two)["sha"].clone();
    assert!(f.approve(one).status.success());
    // The second change moves to the new head. Its files are different, so its QA pass stays valid.
    until(|| (f.card(two)["sha"] != before).then_some(()));
    f.stage(two, "ready to merge");
    assert_eq!(f.events(two).matches("review.planned").count(), 1);
    assert!(f.approve(two).status.success());
    assert_eq!(f.main("one.txt").as_deref(), Some("good"));
    assert_eq!(f.main("two.txt").as_deref(), Some("good"));
}

#[test]
fn a_conflict_becomes_a_correction_that_keeps_both_changes() {
    let f = team("qa_and_fixes");
    let one = f.order("alpha-dev", "write demo.txt first", "demo.txt", &[]);
    let two = f.order("alpha-dev2", "write demo.txt second", "demo.txt", &[]);
    f.begin(one);
    f.begin(two);
    f.stage(one, "ready to merge");
    f.stage(two, "ready to merge");
    assert!(f.approve(one).status.success());
    let fixed = f.correction(two);
    assert!(f.events(two).contains("Both changed: demo.txt"));
    f.stage(fixed, "ready to merge");
    assert!(f.approve(fixed).status.success());
    assert_eq!(f.main("demo.txt").as_deref(), Some("first\nsecond"));
}

#[test]
fn a_failed_task_continues_in_its_own_checkout() {
    let f = team("qa_and_fixes");
    let dev = f.order(
        "alpha-dev",
        "Stop once, then write demo.txt good",
        "demo.txt",
        &[],
    );
    let later = f.order(
        "alpha-dev2",
        "write two.txt good",
        "two.txt",
        &["--after", &dev.to_string()],
    );
    f.begin(dev);
    let card = f.stage(dev, "failed");
    assert!(
        card["needs_you"]
            .as_str()
            .unwrap()
            .contains("brigade retry"),
        "{card}"
    );
    // A failure is not a decision, so work that needs this task still waits.
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(f.card(later)["state"], "queued");
    until(|| {
        cli(&f.ws.root, &["retry", &dev.to_string()])
            .status
            .success()
            .then_some(())
    });
    f.stage(dev, "ready to merge");
    assert!(f.approve(dev).status.success());
    assert_eq!(f.main("demo.txt").as_deref(), Some("good"));
    assert!(f.events(dev).contains("requeued"));
}

#[test]
fn undo_builds_a_reviewed_change_that_keeps_later_work() {
    let f = team("qa_and_fixes");
    let mut done = Vec::new();
    for (agent, file) in [("alpha-dev", "one.txt"), ("alpha-dev2", "two.txt")] {
        let id = f.order(agent, &format!("write {file} good"), file, &[]);
        f.begin(id);
        f.stage(id, "ready to merge");
        assert!(f.approve(id).status.success());
        done.push(id);
    }
    let undo = ok(&f.ws.root, &["undo", &done[0].to_string()])["id"]
        .as_i64()
        .unwrap();
    f.stage(undo, "ready to merge");
    assert!(f.main("one.txt").is_some());
    assert!(f.approve(undo).status.success());
    assert_eq!(
        (f.main("one.txt"), f.main("two.txt").as_deref()),
        (None, Some("good"))
    );
}

#[test]
fn blocked_qa_waits_for_the_operator_and_a_new_check_can_pass() {
    let f = team("qa_and_fixes");
    let dev = f.order("alpha-dev", "write demo.txt unclear", "demo.txt", &[]);
    f.begin(dev);
    let card = f.stage(dev, "QA is blocked");
    assert!(card["needs_you"]
        .as_str()
        .unwrap()
        .contains("brigade retest"));
    assert!(!f.approve(dev).status.success());
    ok(&f.ws.root, &["retest", &dev.to_string()]);
    f.stage(dev, "ready to merge");
    assert!(f.approve(dev).status.success());
}

#[test]
fn paused_automation_starts_nothing_until_it_resumes() {
    let f = team("qa_and_fixes");
    assert_eq!(ok(&f.ws.root, &["pause"])["automatic"], false);
    let dev = f.order("alpha-dev", "write demo.txt good", "demo.txt", &[]);
    f.begin(dev);
    f.state(dev, "submitted", true);
    thread::sleep(Duration::from_millis(2500));
    assert!(!f.events(dev).contains("tests.passed"));
    ok(&f.ws.root, &["resume"]);
    f.stage(dev, "ready to merge");
}
