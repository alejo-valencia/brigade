//! The real Copilot CLI in tmux with a local robot model. No account, no network and no credits.
//! Run it with: cargo test --test copilot -- --ignored
mod common;
use common::*;
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
};

fn text(message: &Value) -> String {
    match &message["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
        _ => String::new(),
    }
}
/// The model runs each line "DO: <command>" of the last message, and then says "Finished." The
/// command `ask_user <question>` opens a form.
fn answer(mut stream: TcpStream, seen: &Mutex<Vec<Value>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let (mut line, mut length) = (String::new(), 0);
    while reader.read_line(&mut line)? > 2 {
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
        line.clear();
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    let orders = |m: &Value| m["role"] == "user" && text(m).contains("DO: ");
    let last = messages.iter().rposition(orders).unwrap_or(messages.len());
    let tasks = messages.get(last).map(text).unwrap_or_default();
    let mut tasks = tasks.lines().filter_map(|l| l.strip_prefix("DO: "));
    let done = messages[last.min(messages.len())..].iter();
    let done = done.filter(|m| m["role"] == "tool").count();
    let task = tasks.nth(done).filter(|_| request["tools"].is_array());
    let (delta, reason) = match task {
        Some(command) => {
            let (name, input) = match command.strip_prefix("ask_user ") {
                Some(question) => {
                    let role = json!({"type":"string","enum":["developer","QA"]});
                    let form = json!({"properties":{"role":role}});
                    (
                        "ask_user",
                        json!({"message":question,"requestedSchema":form}),
                    )
                }
                None => {
                    let description = "A step of the robot";
                    ("bash", json!({"command":command,"description":description}))
                }
            };
            let function = json!({"name":name,"arguments":input.to_string()});
            let call = json!({"index":0,"id":format!("call_{length}_{done}"),"type":"function","function":function});
            (
                json!({"role":"assistant","tool_calls":[call]}),
                "tool_calls",
            )
        }
        None => (json!({"role":"assistant","content":"Finished."}), "stop"),
    };
    if request["tools"].is_array() {
        seen.lock().unwrap().push(Value::Array(messages));
    }
    let chunk = |delta: Value, reason: Option<&str>| {
        json!({"id":"x","object":"chat.completion.chunk","created":1,"model":"robot",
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

#[test]
#[ignore = "needs the GitHub Copilot CLI"]
fn a_team_of_real_copilot_sessions_works_together() {
    let given = std::env::var_os("BRIGADE_TEST_COPILOT").map(PathBuf::from);
    let real = given.unwrap_or_else(|| {
        let folders = std::env::var_os("PATH").unwrap();
        let mut programs = std::env::split_paths(&folders).map(|d| d.join("copilot"));
        programs
            .find(|p| p.is_file())
            .expect("install the Copilot CLI")
    });
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = log.clone();
            thread::spawn(move || answer(stream, &log));
        }
    });
    // Only the home folder and the model provider are different from a normal session.
    let home = tempfile::tempdir().unwrap();
    let s = Stage::new(&format!(
        "#!/bin/bash\nexport COPILOT_HOME='{}' COPILOT_OFFLINE=true COPILOT_MODEL=robot COPILOT_PROVIDER_BASE_URL=http://127.0.0.1:{port}/v1 COPILOT_PROVIDER_API_KEY=local COPILOT_PROVIDER_MAX_PROMPT_TOKENS=100000 COPILOT_PROVIDER_MAX_OUTPUT_TOKENS=4000\nexec '{}' \"$@\"\n",
        home.path().display(),
        real.display()
    ));
    // The last conversation in which an agent received a text.
    let conversation = |agent: &str, part: &str| {
        let seen = seen.lock().unwrap();
        let own = format!("You are `{agent}` in a Brigade team");
        let mut all = seen.iter().rev().map(Value::to_string);
        all.find(|c| c.contains(&own) && c.contains(part))
    };
    s.ok("user", &["init"]);
    fs::write(s.root.join(".brigade/TEAM.md"), "Prices are in cents.\n").unwrap();

    // The person opens the team, trusts the folder, and gives the first order.
    s.person_opens_the_team();
    s.until("trust question", || {
        s.person_sees("Do you trust the files in this folder?")
    });
    s.person_types(&["Enter"]);
    s.until("input line", || {
        let screen = s.tmux(&["capture-pane", "-p", "-t", &s.pane("main")]);
        screen.lines().any(|l| l.trim_end() == "❯")
    });
    let work = "Add discounts\nDO: echo half > fares.txt && git add . && git commit -qm 'Add discounts'\nDO: sleep 12\nDO: brigade send main 'Done, tests pass'\n";
    fs::write(s.path("work.txt"), work).unwrap();
    let order = format!(
        "DO: brigade start web-dev - < {}",
        s.path("work.txt").display()
    );
    // From now on, tmux tells the colors of the terminal. So the next sessions draw a colored box
    // around their input line, as they do when a person looks at the team.
    s.tmux(&["set-option", "-g", "window-style", "fg=#d0d7de,bg=#0d1117"]);
    s.person_types(&["-l", &order]);
    thread::sleep(std::time::Duration::from_millis(500));
    s.person_types(&["Enter"]);

    // Brigade answers the trust question for its agents. The rules are a part of the session.
    s.until("commit", || {
        s.branches("web").len() == 2
            && s.git("web", &["log", "--oneline", "brigade/web-dev.1"])
                .contains("discounts")
    });
    let start = conversation("web-dev", "Message from main").unwrap();
    assert!(start.contains("Prices are in cents.") && start.contains("Add discounts"));
    // A busy agent gets a message during its work, with all of its lines.
    s.ok(
        "main",
        &[
            "send",
            "web-dev",
            "The contract changed.\nChildren pay half.",
        ],
    );
    s.until("message in a busy session", || {
        conversation("web-dev", "Children pay half.").is_some()
    });
    let screen = s.tmux(&["capture-pane", "-p", "-t", &s.pane("web-dev")]);
    assert!(screen.contains("\n┃"), "no colored box in {screen}");
    s.until("report", || {
        conversation("main", "Done, tests pass").is_some()
    });
    assert!(s
        .ok("main", &["read", "web-dev"])
        .contains("Children pay half."));

    // Copilot shows a list for a word that starts with @. The message must leave the input line.
    let last_word = "- Read @web/README.md";
    s.ok("web-dev", &["send", "main", last_word]);
    s.until("message with a file name", || {
        conversation("main", last_word).is_some()
    });

    // A stopped agent continues with everything that it knew.
    let said = s.ok("main", &["stop", "web-dev"]);
    assert!(said.contains("brigade/web-dev.1 stays"), "{said}");
    s.ok(
        "main",
        &["start", "web-dev", "--continue", "QA found a mistake."],
    );
    s.until("continued session", || {
        conversation("web-dev", "QA found a mistake.")
            .is_some_and(|c| c.contains("Children pay half."))
    });

    // A form waits for the person. When the person leaves, it closes, and the turn continues.
    s.person_types(&["-l", "DO: ask_user Which role?"]);
    thread::sleep(std::time::Duration::from_millis(500));
    s.person_types(&["Enter"]);
    s.until("form", || {
        s.person_sees("Which role?") && s.person_sees("asks you")
    });
    let said = s.ok("web-dev", &["send", "main", "The mistake is corrected"]);
    assert_eq!(said, "main gets it when its input line is free.");
    s.person_types(&["C-b", "d"]);
    s.until("message after the form", || {
        conversation("main", "The mistake is corrected")
            .is_some_and(|c| c.contains("nobody is at the terminal"))
    });
    s.ok("user", &["stop", "--all"]);
}
