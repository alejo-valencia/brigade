//! Roles, required steps, shared documents, team changes and rules between repositories.
mod common;
use brigade_core::store::Store;
use brigade_runtime::ipc::{call, workspace_from_env, HookCall, Request, Tool};
use common::*;
use serde_json::{json, Value};
use std::fs;

fn hook(event: &str, tool: &str, paths: &[&str]) -> Request {
    Request::Hook {
        call: HookCall {
            event: event.into(),
            tool: Some(tool.into()),
            paths: paths.iter().map(|p| (*p).to_owned()).collect(),
            ..Default::default()
        },
    }
}
fn robot(f: &Fixture, agents: &[&str]) {
    let args = ["--ignored", "--exact", "member_fixture", "--nocapture"];
    f.harness("robot", agents, &args, "m");
}
#[test]
#[ignore = "agent launched by the tests in this file"]
fn member_fixture() {
    let ws = workspace_from_env().unwrap();
    let try_tool = |t| call(&ws, Request::Tool { call: t });
    let tool = |t| try_tool(t).unwrap();
    let brief = tool(Tool::TaskBrief {});
    let title = brief["task"]["title"].as_str().unwrap().to_owned();
    let report = |v: Value| fs::write(ws.root.join("report.json"), v.to_string()).unwrap();
    if title.starts_with("Follow the steps") {
        let early = call(&ws, hook("preToolUse", "edit", &["demo.txt"])).unwrap();
        let refused = try_tool(Tool::TaskSubmit {}).unwrap_err().to_string();
        assert!(try_tool(Tool::StepDone {
            step: "start-9".into(),
            note: "x".into()
        })
        .is_err());
        for step in ["start-1", "submit-1"] {
            tool(Tool::StepDone {
                step: step.into(),
                note: "Read it, no surprises".into(),
            });
        }
        let later = call(&ws, hook("preToolUse", "edit", &["demo.txt"])).unwrap();
        let read = call(&ws, hook("preToolUse", "view", &["README.md"])).unwrap();
        report(json!({"early":early,"refused":refused,"later":later,"read":read,"brief":brief}));
        let _ = try_tool(Tool::TaskSubmit {});
        return;
    }
    if title.starts_with("Read the documents") {
        let mut text = String::new();
        let mut from = 0;
        loop {
            let page = tool(Tool::KnowledgeRead {
                path: "docs/contract.md".into(),
                from,
            });
            text.push_str(page["text"].as_str().unwrap());
            match page["next"].as_u64() {
                Some(next) => from = next as usize,
                None => break,
            }
        }
        let folder = brief["repositories"]["alpha"].as_str().unwrap().to_owned();
        let readme = fs::read_to_string(format!("{folder}/README.md")).unwrap();
        let copy = call(
            &ws,
            hook("preToolUse", "view", &[&format!("{folder}/README.md")]),
        )
        .unwrap();
        let original = ws.root.join("alpha/README.md");
        let own = call(
            &ws,
            hook("preToolUse", "view", &[original.to_str().unwrap()]),
        )
        .unwrap();
        let secret = fs::metadata(format!("{folder}/.env")).is_ok();
        report(
            json!({"bytes":text.len(),"end":text.ends_with("the last rule\n"),"readme":readme,
            "copy":copy,"own":own,"secret":secret,"documents":brief["documents"]}),
        );
        tool(Tool::KnowledgePropose {
            title: "Seat numbers".into(),
            body: "Start at 1.".into(),
            replaces: None,
        });
        let change = serde_json::from_value(json!({
            "agents":{"alpha-security":{"role":"security","repo":"alpha","paths":["src/auth"],"instructions":"security.md"}},
            "instructions":{"security.md":"## Before you submit\n- Try the change without a session\n"},
            "rules":{"parity":{"repo":"alpha","planner":"beta-pm","when":{"paths":["src"]}}}
        })).unwrap();
        tool(Tool::TeamPropose {
            change,
            reason: "Sign-in code needs its own reviewer".into(),
        });
    }
    if brief["role"] == "pm" {
        report(json!({"title":title,"context":brief["context"]}));
    }
    tool(Tool::TaskSubmit {});
}
impl Fixture {
    fn report(&self) -> Value {
        serde_json::from_slice(&fs::read(self.ws.root.join("report.json")).unwrap()).unwrap()
    }
    fn tasks(&self) -> Vec<Value> {
        let board = call(&self.ws, Request::Status).unwrap();
        board["tasks"].as_array().unwrap().clone()
    }
}

#[test]
fn required_steps_block_the_first_edit_and_the_submission() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let file = root.join("dev.md");
    fs::write(&file, "Use short names.\n\n## Before you start\n- Read docs/contract.md\n\n## Before you submit\n- Run the full suite\n").unwrap();
    let saved = ok(root, &["role", "set", "developer", file.to_str().unwrap()]);
    assert_eq!(saved["steps"].as_array().unwrap().len(), 2);
    robot(&f, &["alpha-dev"]);
    let id = add(root, "alpha-dev", "Follow the steps");
    ok(root, &["start", &id.to_string()]);
    until(|| {
        (f.ws.root.join("report.json").is_file() && f.tasks()[0]["state"] != "running")
            .then_some(())
    });
    let r = f.report();
    let early = r["early"]["permissionDecisionReason"].as_str().unwrap();
    assert!(early.contains("start-1 (Read docs/contract.md)"), "{early}");
    assert!(
        r["refused"]
            .as_str()
            .unwrap()
            .contains("submit-1 (Run the full suite)"),
        "{r}"
    );
    assert_eq!((&r["later"], &r["read"]), (&json!({}), &json!({})));
    assert!(r["brief"]["instructions"]
        .as_str()
        .unwrap()
        .contains("Use short names."));
}

#[test]
fn the_master_reads_full_documents_and_clean_copies_and_suggests_a_team() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let long = "One rule of the contract. ".repeat(2000) + "the last rule\n";
    fs::write(root.join("docs/contract.md"), &long).unwrap();
    fs::write(root.join("alpha/.env"), "TOKEN=private\n").unwrap();
    ok(root, &["reindex"]);
    robot(&f, &["master"]);
    let id = ok(root, &["ask", "Read the documents"])["id"]
        .as_i64()
        .unwrap();
    f.state(id, "done", true);
    let r = f.report();
    assert_eq!((&r["bytes"], &r["end"]), (&json!(long.len()), &json!(true)));
    assert!(r["readme"]
        .as_str()
        .unwrap()
        .contains("alpha demo repository"));
    assert_eq!((&r["copy"], &r["secret"]), (&json!({}), &json!(false)));
    assert!(r["own"]["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .contains("outside"));
    assert!(r["documents"].to_string().contains("docs/contract.md"));
    // A suggestion changes nothing until the operator accepts it.
    assert!(!f.ws.load().unwrap().agents.contains_key("alpha-security"));
    let shown = ok(root, &["team", "show"]);
    assert_eq!(shown[0]["reason"], "Sign-in code needs its own reviewer");
    ok(root, &["team", "accept", &shown[0]["id"].to_string()]);
    let cfg = f.ws.load().unwrap();
    let added = &cfg.agents["alpha-security"];
    assert_eq!(
        (added.team.as_str(), added.paths[0].as_str()),
        ("alpha", "src/auth")
    );
    assert!(
        added.contacts.contains(&"alpha-dev".into())
            && cfg.agents["master"]
                .contacts
                .contains(&"alpha-security".into())
    );
    assert_eq!(cfg.on_merge["parity"].when.paths, ["src"]);
    assert_eq!(
        f.ws.instructions("security").unwrap().unwrap().steps.len(),
        1
    );
    assert_eq!(ok(root, &["team", "show"]), json!([]));
    // Only changes in those paths need the new reviewer.
    let names = |files: &[&str]| {
        let files: Vec<_> = files.iter().map(|f| (*f).to_owned()).collect();
        cfg.reviewers("alpha", &files)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&["src/page.js"]), ["alpha-qa"]);
    assert_eq!(
        names(&["src/auth/login.js"]),
        ["alpha-qa", "alpha-security"]
    );
}

#[test]
fn a_rule_starts_the_other_team_only_for_matching_changes() {
    let f = Fixture::new();
    let root = &f.ws.root;
    robot(&f, &["beta-pm"]);
    f.flow("off", "qa_and_fixes");
    let rule = [
        "rule",
        "set",
        "parity",
        "--repo",
        "alpha",
        "--planner",
        "beta-pm",
        "--path",
    ];
    ok(root, &[&rule[..], &["src"]].concat());
    let (skipped, _) = f.merged("Change only the demo file");
    let started = || f.tasks().iter().filter(|t| t["agent"] == "beta-pm").count();
    assert_eq!(started(), 0);
    let events = ok(root, &["events", &skipped.to_string()]).to_string();
    assert!(events.contains("trigger.skipped"), "{events}");
    ok(root, &[&rule[..], &["demo.txt"]].concat());
    let (source, sha) = f.merged("Add the seat map");
    // The operator chose the rule, so its plan starts without another command.
    let plan = until(|| {
        f.tasks()
            .into_iter()
            .find(|t| t["agent"] == "beta-pm" && t["state"] == "done")
    });
    let r = f.report();
    let title = r["title"].as_str().unwrap();
    assert!(
        title.contains("Add the seat map") && title.contains(&sha),
        "{title}"
    );
    let context = r["context"].as_str().unwrap();
    let copy =
        f.ws.run_dir(plan["id"].as_i64().unwrap())
            .join("source/alpha/demo.txt");
    assert!(
        context.contains(&format!("task {source}")) && context.contains("source/alpha"),
        "{context}"
    );
    assert!(copy.is_file());
    f.state(plan["id"].as_i64().unwrap(), "done", true);
    ok(root, &["rule", "remove", "parity"]);
    assert!(f.ws.load().unwrap().on_merge.is_empty());
}

#[test]
fn trusted_roles_update_shared_notes_and_planners_learn_about_canceled_work() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let mut db = Store::open(&f.ws).unwrap();
    let task = add(root, "beta-pm", "Plan");
    db.propose("first", task, "Seats", "Start at 1.", None)
        .unwrap();
    ok(root, &["knowledge", "accept", "first"]);
    let note = ".brigade/knowledge/first.md";
    db.propose("second", task, "Seats", "Start at 100.", Some(note))
        .unwrap();
    assert!(db
        .propose("third", task, "Seats", "x", Some("docs/workspace.md"))
        .is_err());
    ok(root, &["knowledge", "accept", "second"]);
    let found = ok(root, &["knowledge", "search", "seats"]);
    assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
    assert!(fs::read_to_string(root.join(note))
        .unwrap()
        .contains("Start at 100."));
    // The master planned this task, so it gets the reason when the operator cancels it.
    let master = ok(root, &["ask", "Document the plan"])["id"]
        .as_i64()
        .unwrap();
    f.state(master, "done", true);
    let child = f
        .tasks()
        .into_iter()
        .find(|t| t["parent"] == master)
        .unwrap()["id"]
        .to_string();
    ok(root, &["cancel", &child, "--reason", "The API changed"]);
    let inbox = db.inbox("master", None).unwrap();
    assert!(
        inbox[0]["body"]
            .as_str()
            .unwrap()
            .contains("The API changed"),
        "{inbox:?}"
    );
}

#[test]
fn agents_are_managed_from_the_command_line() {
    let f = Fixture::new();
    let root = &f.ws.root;
    let set = [
        "agent",
        "set",
        "alpha-ui",
        "--role",
        "developer",
        "--repo",
        "alpha",
    ];
    ok(root, &set);
    let cfg = f.ws.load().unwrap();
    assert_eq!(
        cfg.agents["alpha-ui"].contacts,
        ["alpha-dev", "alpha-pm", "alpha-qa", "master"]
    );
    assert!(cfg.agents["alpha-pm"].contacts.contains(&"alpha-ui".into()));
    let wrong = cli(root, &[&set[..], &["--path", "src"]].concat());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("only QA and security"));
    let missing = cli(root, &[&set[..], &["--instructions", "ui"]].concat());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("brigade role set ui"));
    ok(root, &["agent", "remove", "alpha-ui"]);
    let cfg = f.ws.load().unwrap();
    assert!(cfg
        .agents
        .values()
        .all(|a| !a.contacts.contains(&"alpha-ui".into())));
    assert!(!cli(root, &["agent", "remove", "master"]).status.success());
}
