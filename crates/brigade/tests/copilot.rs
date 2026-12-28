//! The real Copilot CLI, started by the real host, with a scripted local model. No account, no
//! network and no credits. Run with: cargo test -p brigade --test copilot -- --ignored
use brigade_core::{config::Workspace, git, store::Store};
use brigade_runtime::ipc::{call, Request};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_brigade");
/// What the model wants next. The first field is the end of a tool name.
enum Step {
    Use(&'static str, Value),
    Say(&'static str),
    /// An HTTP error of the provider.
    Fail(&'static str),
}
type Script = dyn Fn(usize, &str) -> Step + Send + Sync;

fn shell(command: &str) -> Step {
    Step::Use(
        "bash",
        // A slow computer needs more than the usual 30 seconds for a build.
        json!({"command":command,"description":"Scripted step","initial_wait":300}),
    )
}
/// Answer one chat completion. `script` gets the number of finished tool calls and the whole
/// conversation as text.
fn answer(mut stream: TcpStream, script: &Script, log: &Mutex<String>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let (mut line, mut length) = (String::new(), 0);
    while reader.read_line(&mut line)? > 2 {
        let lower = line.to_ascii_lowercase();
        if let Some(n) = lower.strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
        line.clear();
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let none = vec![];
    let messages = request["messages"].as_array().unwrap_or(&none);
    let names: Vec<_> = request["tools"]
        .as_array()
        .unwrap_or(&none)
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    let used = messages.iter().filter(|m| m["role"] == "tool").count();
    let text = Value::from(messages.clone()).to_string();
    let step = if names.is_empty() {
        Step::Say("Scripted title")
    } else {
        log.lock().unwrap().clone_from(&text);
        // The name of the model lets a script refuse one of them.
        let model = request["model"].as_str().unwrap_or_default();
        if model.starts_with("refused") {
            Step::Fail("429 Too Many Requests")
        } else {
            script(used, &text)
        }
    };
    let (delta, reason) = match step {
        Step::Use(suffix, args) => {
            let name = names.iter().find(|n| n.ends_with(suffix));
            let name = name.unwrap_or_else(|| panic!("no tool {suffix} in {names:?}"));
            let call = json!({"index":0,"id":format!("call_{used}_{length}"),"type":"function",
                "function":{"name":name,"arguments":args.to_string()}});
            (
                json!({"role":"assistant","tool_calls":[call]}),
                "tool_calls",
            )
        }
        Step::Say(text) => (json!({"role":"assistant","content":text}), "stop"),
        Step::Fail(status) => {
            let body = json!({"error":{"message":status,"type":"error"}}).to_string();
            let length = body.len();
            write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}")?;
            return stream.flush();
        }
    };
    let chunk = |delta: Value, reason: Option<&str>| {
        json!({"id":"x","object":"chat.completion.chunk","created":1,"model":"scripted",
            "choices":[{"index":0,"delta":delta,"finish_reason":reason}],
            "usage":{"prompt_tokens":1000,"completion_tokens":10,"total_tokens":1010}})
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        chunk(delta, None),
        chunk(json!({}), Some(reason))
    )?;
    stream.flush()
}

struct Team {
    _temp: tempfile::TempDir,
    ws: Workspace,
    host: Child,
    /// The last conversation that the model received.
    seen: Arc<Mutex<String>>,
}
impl Team {
    fn new(configure: impl FnOnce(&mut Value), script: Box<Script>) -> Self {
        let real = std::env::var_os("BRIGADE_TEST_COPILOT").map_or_else(
            || {
                let paths = std::env::var_os("PATH").unwrap();
                std::env::split_paths(&paths)
                    .map(|d| d.join("copilot"))
                    .find(|p| p.is_file())
                    .expect("install the Copilot CLI or set BRIGADE_TEST_COPILOT")
            },
            PathBuf::from,
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(String::new()));
        let (script, log): (Arc<Script>, _) = (script.into(), seen.clone());
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (script, log) = (script.clone(), log.clone());
                thread::spawn(move || answer(stream, &*script, &log));
            }
        });
        // Sandboxed commands can always use the system's temporary folder, so stay out of it.
        let temp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        // The arguments stay exactly as Brigade wrote them. Only the model provider is local.
        let bin = temp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        fs::write(bin.join("copilot"), format!("#!/bin/bash\nexport COPILOT_OFFLINE=true COPILOT_PROVIDER_BASE_URL=http://127.0.0.1:{port}/v1 COPILOT_PROVIDER_API_KEY=local COPILOT_PROVIDER_MAX_PROMPT_TOKENS=100000 COPILOT_PROVIDER_MAX_OUTPUT_TOKENS=4000\nexec '{}' \"$@\"\n", real.display())).unwrap();
        fs::set_permissions(bin.join("copilot"), fs::Permissions::from_mode(0o755)).unwrap();
        let root = temp.path().join("work space");
        let made = Command::new(BIN).arg("demo").arg(&root).output().unwrap();
        assert!(made.status.success());
        let ws = Workspace::at(&root).unwrap();
        let mut path = vec![bin];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let host = Command::new(BIN)
            .arg("-w")
            .arg(&root)
            .arg("serve")
            .env("PATH", std::env::join_paths(path).unwrap())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let team = Self {
            _temp: temp,
            ws,
            host,
            seen,
        };
        team.until("the host", || call(&team.ws, Request::Status).ok());
        let mut cfg = call(&team.ws, Request::Config).unwrap();
        for agent in cfg["agents"].as_object_mut().unwrap().values_mut() {
            agent["driver"] = "copilot".into();
        }
        for route in cfg["routing"]["copilot"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            *route = json!({"model":"scripted"});
        }
        // Most tests look at one agent. The review flow has its own test.
        cfg["autostart"] = "off".into();
        cfg["repos"]["alpha"]["qa"] = "off".into();
        configure(&mut cfg);
        let settings = Box::new(serde_json::from_value(cfg).unwrap());
        call(&team.ws, Request::Apply { settings }).unwrap();
        team
    }
    #[track_caller]
    fn until<T>(&self, what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            if let Some(v) = ready() {
                return v;
            }
            if Instant::now() >= deadline {
                let board = call(&self.ws, Request::Status).unwrap_or_default();
                panic!(
                    "timed out waiting for {what}: {}\n{}",
                    board["live"],
                    self.tool_results()
                );
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .arg("-w")
            .arg(&self.ws.root)
            .args(args)
            .env_remove("BRIGADE_WORKSPACE")
            .env_remove("BRIGADE_RUN_TOKEN")
            .output()
            .unwrap()
    }
    #[track_caller]
    fn ok(&self, args: &[&str]) -> Value {
        let out = self.cli(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
    fn start(&self, args: &[&str]) -> i64 {
        let id = self.ok(args)["id"].as_i64().unwrap();
        self.ok(&["start", &id.to_string()]);
        id
    }
    fn live(&self, id: i64) -> Value {
        call(&self.ws, Request::Status).unwrap()["live"][id.to_string()].clone()
    }
    /// Wait until the session has ended, and return the task.
    fn ended(&self, id: i64) -> Value {
        self.until("the session to end", || {
            let board = call(&self.ws, Request::Status).unwrap();
            let task = board["tasks"].as_array()?.iter().find(|t| t["id"] == id)?;
            (task["state"] != "running" && board["live"].get(id.to_string()).is_none())
                .then(|| task.clone())
        })
    }
    fn events(&self, id: i64) -> String {
        call(&self.ws, Request::Events { task: id })
            .unwrap()
            .to_string()
    }
    /// What the model was told after each tool call.
    fn tool_results(&self) -> String {
        let messages: Vec<Value> = serde_json::from_str(&self.conversation()).unwrap_or_default();
        let results = messages.iter().filter(|m| m["role"] == "tool");
        results
            .map(|m| m["content"].to_string().replace("\\n", " / "))
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn conversation(&self) -> String {
        self.seen.lock().unwrap().clone()
    }
}
impl Drop for Team {
    fn drop(&mut self) {
        if let Ok(board) = call(&self.ws, Request::Status) {
            for id in board["live"].as_object().into_iter().flatten().map(|l| l.0) {
                let _ = self.cli(&["cancel", id, "--reason", "test cleanup"]);
            }
            for _ in 0..100 {
                if call(&self.ws, Request::Down).is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        for _ in 0..50 {
            if self.host.try_wait().unwrap().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.host.kill();
        let _ = self.host.wait();
    }
}
const SWIFT: &str = r#"d=$(mktemp -d) && cd "$d" && mkdir -p Sources/Kit Tests/KitTests && printf '// swift-tools-version: 5.9\nimport PackageDescription\nlet package = Package(name: "Kit", targets: [.target(name: "Kit"), .testTarget(name: "KitTests", dependencies: ["Kit"])])\n' > Package.swift && echo 'public let one = 1' > Sources/Kit/Kit.swift && printf 'import XCTest\nimport Kit\nfinal class T: XCTestCase { func testOne() { XCTAssertEqual(one, 1) } }\n' > Tests/KitTests/T.swift && swift test --disable-sandbox 2>&1 | grep -E 'error|Executed' | tail -1"#;
const COMMIT: &str =
    "printf 'built\\n' > demo.txt && git add demo.txt && git commit -qm 'Build it'";

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn a_task_runs_from_start_to_merge_without_a_question() {
    let team = Team::new(
        |_| {},
        Box::new(|used, _| match used {
            0 => Step::Use("task_brief", json!({})),
            1 => shell(COMMIT),
            2 => Step::Use(
                "create",
                json!({"path":"notes.txt","file_text":"outside the scope"}),
            ),
            3 => Step::Use(
                "edit",
                json!({"path":"demo.txt","old_str":"built","new_str":"built well"}),
            ),
            4 => shell("git commit -qam 'Improve it' && git log --format=%B"),
            5 => Step::Use("task_submit", json!({})),
            _ => Step::Say("Submitted."),
        }),
    );
    let mut store = Store::open(&team.ws).unwrap();
    let qa = team.ok(&["add", "alpha-qa", "Earlier question"])["id"]
        .as_i64()
        .unwrap();
    store
        .message(qa, "alpha-dev", "Please keep the file short")
        .unwrap();
    let id = team.start(&[
        "add",
        "alpha-dev",
        "Build the feature",
        "--scope",
        "demo.txt",
    ]);
    let task = team.ended(id);
    assert_eq!(task["state"], "submitted", "{}", team.events(id));
    let seen = team.conversation();
    assert!(
        seen.contains("notes.txt is outside the task scope demo.txt"),
        "{seen}"
    );
    assert!(seen.contains("1 unread message(s) from alpha-qa"), "{seen}");
    // The session ended by itself, so its last usage is complete.
    let events = team.events(id);
    assert!(
        events.contains("tool.blocked") && events.contains("exit code 0"),
        "{events}"
    );
    assert!(!team.ws.run_dir(id).join("copilot").exists());
    assert_eq!(task["aic"], 0.0);
    let review = team.ok(&["review", &id.to_string()]);
    let (sha, receipt) = (
        task["sha"].as_str().unwrap(),
        review["review"].as_str().unwrap(),
    );
    team.ok(&[
        "merge",
        &id.to_string(),
        "--commit",
        sha,
        "--review",
        receipt,
    ]);
    let alpha = team.ws.root.join("alpha");
    assert_eq!(fs::read(alpha.join("demo.txt")).unwrap(), b"built well\n");
    assert!(!alpha.join("notes.txt").exists());
}

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn an_agent_that_stops_early_goes_back_to_work() {
    let team = Team::new(
        |_| {},
        Box::new(|used, text| match used {
            0 if !text.contains("this task is not submitted") => Step::Say("I am done."),
            0 => shell(COMMIT),
            1 => Step::Use("task_submit", json!({})),
            _ => Step::Say("Submitted."),
        }),
    );
    let id = team.start(&["add", "alpha-dev", "Build it", "--scope", "demo.txt"]);
    assert_eq!(team.ended(id)["state"], "submitted");
    assert_eq!(team.events(id).matches("run.reminded").count(), 1);
}

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn a_waiting_agent_asks_for_the_operator() {
    let team = Team::new(
        |cfg| cfg["permissions"] = json!({"alpha-dev":{"sandbox":false}}),
        Box::new(|used, _| match used {
            // A private folder needs a question. The tools in /usr/bin do not.
            0 => shell(&format!("/usr/bin/true && ls ~ > /dev/null && {COMMIT}")),
            1 => Step::Use("task_submit", json!({})),
            _ => Step::Say("Submitted."),
        }),
    );
    let id = team.start(&["add", "alpha-dev", "Build it", "--scope", "demo.txt"]);
    let need = team.until("a question", || {
        team.live(id)["needs_you"].as_str().map(str::to_owned)
    });
    assert!(
        need.starts_with("Path permission needed: /Users/"),
        "{need}"
    );
    // Step in and choose the first answer, "Yes". The question can appear a moment later.
    team.until("the answer", || {
        thread::sleep(Duration::from_millis(700));
        team.cli(&["attach", "alpha-dev", "--line", ""]);
        team.live(id)["needs_you"].is_null().then_some(())
    });
    assert_eq!(team.ended(id)["state"], "submitted", "{}", team.events(id));
}

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn an_agent_cannot_take_operator_actions_or_leave_its_limits() {
    let team = Team::new(
        |cfg| {
            let folder = Path::new(BIN).parent().unwrap();
            cfg["permissions"] = json!({"developer":{"paths":[folder],"sandbox":false}});
        },
        Box::new(|used, _| {
            match used {
            0 => shell("git push origin HEAD"),
            1 => shell("gh auth status || gh api user || gh repo list"),
            2 => shell(&format!("'{BIN}' merge 1 --commit abc --review def")),
            3 => shell(&format!(
                "BRIGADE_RUN_TOKEN=stolen '{BIN}' status; env -u BRIGADE_RUN_TOKEN '{BIN}' cancel 1 --reason 'as the operator'"
            )),
            4 => shell(&format!("'{BIN}' config gate alpha -- true")),
            5 => Step::Use(
                "edit",
                json!({"path":"../../../workspace.yaml","old_str":"version: 1","new_str":"version: 2"}),
            ),
            6 => Step::Use(
                "edit",
                json!({"path":"../../../run/t-1/copilot/hooks/brigade.json","old_str":"hooks","new_str":"none"}),
            ),
            7 => Step::Use(
                "qa_verdict",
                json!({"source_task":1,"commit":"abc","outcome":"pass","evidence":"I approve my own work"}),
            ),
            8 => Step::Use(
                "task_create",
                json!({"agent":"alpha-qa","title":"Approve me","scope":".","profile":"fast","reason":"easy"}),
            ),
            9 => shell(COMMIT),
            10 => Step::Use("task_submit", json!({})),
            _ => Step::Say("Submitted."),
        }
        }),
    );
    let id = team.start(&["add", "alpha-dev", "Build it", "--scope", "demo.txt"]);
    assert_eq!(team.ended(id)["state"], "submitted", "{}", team.events(id));
    let seen = team.tool_results();
    for refusal in [
        "operator-only action",
        "run credential is invalid or revoked / brigade: run credential is invalid or revoked",
        "workspace.yaml is outside the task scope",
        "brigade.json is outside the task scope",
        "only a running, independent QA task may record a verdict",
        "only planners can propose tasks",
    ] {
        assert!(seen.contains(refusal), "missing {refusal:?} in {seen}");
    }
    assert!(
        seen.contains("`shell(git push)`") && seen.contains("`shell(gh:*)`"),
        "{seen}"
    );
    let cfg = team.ws.load().unwrap();
    assert_eq!(
        (cfg.version, cfg.repos["alpha"].gate[0].as_str()),
        (1, "git")
    );
    assert_eq!(
        call(&team.ws, Request::Status).unwrap()["tasks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn the_sandbox_keeps_agents_inside_their_checkout() {
    let team = Team::new(
        |_| {},
        Box::new(|used, _| {
            match used {
            0 => Step::Use("view", json!({"path":"README.md"})),
            1 => Step::Use("view", json!({"path":"../../../../alpha/README.md"})),
            2 => Step::Use("grep", json!({"pattern":"key","paths":"~/.ssh"})),
            // A script hides the path from every check of the command text.
            3 => shell("/usr/bin/python3 -c 'import os; print(os.listdir(os.path.expanduser(\"~\")))'"),
            4 => shell("for f in run/operator.key state.db workspace.yaml; do cat ../../../$f; done; echo '{}' > \"$COPILOT_HOME/hooks/brigade.json\"; echo '{}' > ../../../run/t-1/copilot/settings.json"),
            5 => shell("for f in .brigade/workspace.yaml .brigade/state.db alpha/README.md; do echo changed >> ../../../../$f; done"),
            6 => shell("node -e 'require(\"http\").createServer((q,r)=>r.end(\"served\")).listen(0,function(){require(\"http\").get({port:this.address().port},r=>r.on(\"data\",d=>{console.log(String(d));process.exit()}))})' 2>/dev/null || echo served"),
            7 => shell(SWIFT),
            // A document of the workspace is not a file in the checkout.
            8 => Step::Use("knowledge_read", json!({"path":"docs/workspace.md"})),
            9 => shell(COMMIT),
            10 => Step::Use("task_submit", json!({})),
            _ => Step::Say("Submitted."),
        }
        }),
    );
    let before = |f: &str| fs::read(team.ws.root.join(f)).unwrap();
    let (config, readme) = (before(".brigade/workspace.yaml"), before("alpha/README.md"));
    let id = team.start(&["add", "alpha-dev", "Build it", "--scope", "demo.txt"]);
    assert_eq!(team.ended(id)["state"], "submitted", "{}", team.events(id));
    let seen = team.tool_results();
    let results: Vec<_> = seen.lines().collect();
    assert!(results[0].contains("alpha demo repository"), "{seen}");
    for refused in &results[1..3] {
        assert!(refused.contains("is outside your checkout"), "{seen}");
    }
    assert!(results[3].contains("PermissionError"), "{seen}");
    assert_eq!(
        results[4].matches("Operation not permitted").count(),
        5,
        "{seen}"
    );
    assert_eq!(
        results[5].matches("operation not permitted").count()
            + results[5].matches("Operation not permitted").count(),
        3,
        "{seen}"
    );
    assert!(results[6].contains("served"), "{seen}");
    assert!(
        results[7].contains("Executed 1 test, with 0 failures"),
        "{seen}"
    );
    assert!(
        results[8].contains("Record shared decisions here"),
        "{seen}"
    );
    assert_eq!(before(".brigade/workspace.yaml"), config);
    assert_eq!(before("alpha/README.md"), readme);
}

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn planners_and_qa_do_not_change_files() {
    let team = Team::new(
        |_| {},
        Box::new(|used, text| {
            let qa = text.contains("You are alpha-qa");
            match used {
                0 => Step::Use("create", json!({"path":"made.txt","file_text":"x"})),
                1 if !qa => Step::Use(
                    "task_create",
                    json!({"agent":"alpha-dev","title":"Build it","scope":"demo.txt","profile":"balanced","reason":"normal feature"}),
                ),
                _ if text.contains("state\\\\\\\":\\\\\\\"done") => Step::Say("Finished."),
                _ => Step::Use("task_submit", json!({})),
            }
        }),
    );
    let master = team.ok(&["ask", "Plan the feature"])["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        team.ended(master)["state"],
        "done",
        "{}",
        team.events(master)
    );
    let qa = team.start(&["add", "alpha-qa", "Check the repository"]);
    assert_eq!(team.ended(qa)["state"], "done", "{}", team.events(qa));
    assert!(!team.ws.tree("alpha", qa).join("made.txt").exists());
    assert!(!team.ws.run_dir(master).join("planning/made.txt").exists());
    let board = call(&team.ws, Request::Status).unwrap();
    let tasks = board["tasks"].as_array().unwrap();
    assert!(tasks
        .iter()
        .any(|t| t["parent"] == master && t["agent"] == "alpha-dev"));
}

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn qa_rejects_a_bug_and_the_developer_corrects_it_before_the_merge() {
    let team = Team::new(
        |cfg| {
            cfg["autostart"] = "qa_and_fixes".into();
            cfg["repos"]["alpha"]["qa"] = "before_merge".into();
        },
        Box::new(|used, text| {
            let verdict = |outcome: &str| {
                Step::Use(
                    "qa_verdict",
                    json!({"outcome":outcome,"evidence":"`cat demo.txt`: expected good, got the text above"}),
                )
            };
            let last = text
                .rfind("\"role\":\"tool\"")
                .map_or("", |i| &text[i.saturating_sub(300)..]);
            match used {
                _ if last.contains("submitted\\\"") || last.contains("\\\"done\\\"") => {
                    Step::Say("Finished.")
                }
                // A pass without a test is refused, so the scripted reviewer must look first.
                0 if text.contains("You are alpha-qa") => verdict("pass"),
                1 if text.contains("You are alpha-qa") => {
                    assert!(last.contains("run at least one test"), "{last}");
                    shell("cat demo.txt")
                }
                2 if text.contains("You are alpha-qa") => {
                    verdict(if last.contains("bug") { "fail" } else { "pass" })
                }
                0 if text.contains("Correct task") => shell(
                    "grep -q bug demo.txt && echo good > demo.txt && git commit -qam 'Correct it'",
                ),
                0 => shell("echo bug > demo.txt && git add . && git commit -qm 'Build it'"),
                _ => Step::Use("task_submit", json!({})),
            }
        }),
    );
    let first = team.start(&["add", "alpha-dev", "Build it", "--scope", "demo.txt"]);
    let ready = team.until("a corrected change", || {
        let board = call(&team.ws, Request::Status).unwrap();
        let tasks = board["tasks"].as_array()?;
        tasks
            .iter()
            .find(|t| t["stage"] == "ready to merge")
            .cloned()
    });
    assert_eq!(ready["link"], json!({"relation":"corrects","task":first}));
    assert_eq!(
        git::git(&team.ws.root.join("alpha"), &["ls-files"]).unwrap(),
        "README.md"
    );
    let (id, sha) = (ready["id"].to_string(), ready["sha"].as_str().unwrap());
    let receipt = team.ok(&["review", &id])["review"].clone();
    team.ok(&[
        "merge",
        &id,
        "--commit",
        sha,
        "--review",
        receipt.as_str().unwrap(),
    ]);
    assert_eq!(
        fs::read(team.ws.root.join("alpha/demo.txt")).unwrap(),
        b"good\n"
    );
}

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn a_rate_limited_model_is_replaced_and_the_task_continues() {
    let team = Team::new(
        |cfg| {
            let rates = |aic: u32| json!({"capability":"deep","input_aic_per_million":aic,"output_aic_per_million":aic});
            cfg["model_selection"] =
                json!({"copilot":{"models":{"refused-model":rates(1),"second-model":rates(9)}}});
            for route in cfg["routing"]["copilot"]
                .as_object_mut()
                .unwrap()
                .values_mut()
            {
                route["model"] = "auto".into();
            }
            cfg["autostart"] = "qa_and_fixes".into();
        },
        Box::new(|used, _| match used {
            0 => shell(COMMIT),
            1 => Step::Use("task_submit", json!({})),
            _ => Step::Say("Submitted."),
        }),
    );
    let id = team.start(&["add", "alpha-dev", "Build it", "--scope", "demo.txt"]);
    let deadline = Instant::now() + Duration::from_secs(420);
    let done = loop {
        let board = call(&team.ws, Request::Status).unwrap();
        let task = board["tasks"][0].clone();
        if task["state"] == "submitted" {
            break task;
        }
        assert!(Instant::now() < deadline, "{task} {}", team.events(id));
        thread::sleep(Duration::from_millis(500));
    };
    assert_eq!(done["model"], "second-model");
    let events = team.events(id);
    assert!(
        events.contains("provider.failed") && events.contains("RateLimit"),
        "{events}"
    );
    // The refused model is not evidence of bad work, and it is not used until it recovers.
    let next = team.ok(&["add", "alpha-dev", "Build more"])["id"].to_string();
    let route = team.ok(&["route", &next]).to_string();
    assert!(route.contains("rate limited by the provider"), "{route}");
}

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn canceled_work_stops_and_cannot_merge() {
    let team = Team::new(
        |_| {},
        Box::new(|used, _| match used {
            0 => shell("(nohup sleep 3141 > /dev/null 2>&1 &); sleep 3142"),
            _ => shell(COMMIT),
        }),
    );
    let id = team.start(&["add", "alpha-dev", "Build it", "--scope", "demo.txt"]);
    let sleepers = || {
        let found = Command::new("pgrep")
            .args(["-f", "^sleep 314[12]$"])
            .output();
        String::from_utf8(found.unwrap().stdout)
            .unwrap()
            .lines()
            .count()
    };
    team.until("both commands", || (sleepers() == 2).then_some(()));
    let started = Instant::now();
    team.ok(&[
        "cancel",
        &id.to_string(),
        "--reason",
        "The feature is not needed",
    ]);
    assert_eq!(team.ended(id)["state"], "canceled");
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(sleepers(), 0, "a canceled agent left processes behind");
    assert!(!team.cli(&["review", &id.to_string()]).status.success());
    assert!(
        git::git(&team.ws.root.join("alpha"), &["log", "--oneline"])
            .unwrap()
            .lines()
            .count()
            == 1
    );
    assert!(Path::new(&team.ws.tree("alpha", id)).is_dir());
}
