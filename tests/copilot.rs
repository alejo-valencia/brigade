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
fn real_copilot_sessions_work_on_the_queue() {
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
    // The last conversation in which the agent of a ticket received a text.
    let conversation = |ticket: &str, part: &str| {
        let seen = seen.lock().unwrap();
        let own = format!("# You do ticket {ticket}");
        let mut all = seen.iter().rev().map(Value::to_string);
        all.find(|c| c.contains(&own) && c.contains(part))
    };
    s.ok("user", &["init"]);
    fs::write(s.root.join(".brigade/RULES.md"), "Prices are in cents.\n").unwrap();
    let is = |number: &str, state: &str| {
        let ticket = s.ok("user", &["show", number]);
        ticket.contains(&format!("\nstate: {state}\n"))
    };

    // The person opens the queue, trusts the folder, and gives the first order.
    s.person_opens_the_queue();
    s.until("trust question", || {
        s.person_sees("Do you trust the files in this folder?")
    });
    s.person_types(&["Enter"]);
    s.until("input line", || {
        let screen = s.tmux(&["capture-pane", "-p", "-t", &s.pane("main")]);
        screen.lines().any(|l| l.trim_end() == "❯")
    });
    let work = "Add discounts\nDO: echo half > fares.txt && git add . && git commit -qm 'Add discounts'\nDO: sleep 12\nDO: brigade ask 'Which currency?' --recommend Euro\n";
    fs::write(s.path("work.txt"), work).unwrap();
    let order = format!(
        "DO: brigade add --in web - < {}",
        s.path("work.txt").display()
    );
    // From now on, tmux tells the colors of the terminal. So the next sessions draw a colored box
    // around their input line, as they do when a person looks at them.
    s.tmux(&["set-option", "-g", "window-style", "fg=#d0d7de,bg=#0d1117"]);
    s.person_types(&["-l", &order]);
    thread::sleep(std::time::Duration::from_millis(500));
    s.person_types(&["Enter"]);

    // Brigade answers the trust question for its agents. The rules are a part of the session.
    s.until("commit", || {
        s.branches("web").len() == 2
            && s.git("web", &["log", "--oneline", "brigade/001-add-discounts"])
                .contains("discounts")
    });
    let start = conversation("001", "Ticket 001: Add discounts").unwrap();
    assert!(start.contains("Prices are in cents."));
    // A busy agent gets a text during its work, with all of its lines.
    s.ok(
        "user",
        &["tell", "1", "The contract changed.\nChildren pay half."],
    );
    s.until("text in a busy session", || {
        conversation("001", "Children pay half.").is_some()
    });
    let screen = s.tmux(&["capture-pane", "-p", "-t", &s.pane("001")]);
    assert!(screen.contains("\n┃"), "no colored box in {screen}");

    // After its question, the session closes. The answer continues it with everything that it knew.
    s.until("question", || is("1", "asks"));
    s.until("closed window", || {
        !s.tmux(&["list-panes", "-a", "-F", "#{@agent}"])
            .contains("001")
    });
    s.ok(
        "user",
        &["answer", "1", "Yen\nDO: brigade done 'Discounts work'"],
    );
    s.until("result", || is("1", "done"));
    assert!(conversation("001", "The user answers your question:")
        .is_some_and(|c| c.contains("Children pay half.") && c.contains("Yen")));
    assert_eq!(s.file("web/fares.txt"), "half\n");

    // Copilot shows a list for a word that starts with @. The text must leave the input line.
    s.ok("user", &["add", "--in", "web", "Think"]);
    s.until("second session", || {
        conversation("002", "Ticket 002: Think").is_some()
    });
    let last_word = "- Read @web/README.md";
    s.ok("user", &["tell", "2", last_word]);
    s.until("text with a file name", || {
        conversation("002", last_word).is_some()
    });
    // It stops without a result, and gets a note.
    s.until("note", || {
        conversation("002", "Your turn ended, but this ticket is still open.").is_some()
    });
    s.ok("user", &["stop"]);
    assert!(is("2", "working"));
}
