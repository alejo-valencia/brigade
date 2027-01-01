//! A team in tmux with a robot instead of Copilot. No account and no credits.
mod common;
use common::*;
use std::fs;

/// It runs each line "DO: <command>" that it receives, and writes down everything that it hears.
const ROBOT: &str = r#"#!/bin/bash
notes="${COPILOT_CUSTOM_INSTRUCTIONS_DIRS%%,*}"
while [ $# -gt 0 ]; do
  case "$1" in
    --interactive) first="$2"; shift ;;
    --session-id) echo "$2" >> "$notes/conversations"; shift ;;
    --usage-output-file) usage="$2"; shift ;;
    --model) echo "$2" >> "$notes/models"; shift ;;
    --fail) echo "error: this robot is broken"; exit 1 ;;
  esac
  shift
done
trap 'n=$(wc -l < "$notes/conversations"); echo "{\"totalNanoAiu\":$((n * 2500000000))}" > "$usage"; exit' EXIT HUP
hear() {
  printf '%s\n' "$1" >> "$notes/heard"
  [ "$1" = ASK ] && { printf '\n Copilot needs information.\n  ❯ QA\n esc cancel\n'; IFS= read -rsn1 -d '' key; printf '\n'; }
  printf '%s\n' "$1" | sed -n 's/^DO: //p' | while IFS= read -r line; do bash -c "$line" < /dev/null; done
}
[ -n "$first" ] && hear "$first"
# The sign has a line of its own, also if several lines arrive at the same moment.
while printf '\n❯ ' && IFS= read -r line; do hear "$line"; done
"#;
fn team() -> Stage {
    let stage = Stage::new(ROBOT);
    stage.ok("user", &["init"]);
    stage
}
impl Stage {
    fn heard(&self, agent: &str) -> String {
        self.file(&format!(".brigade/run/{agent}/heard"))
    }
    fn state(&self, agent: &str) -> String {
        let list = self.ok("user", &["list"]);
        let (_, rest) = list.split_once(&format!("{agent}: ")).unwrap();
        rest.lines().next().unwrap().to_owned()
    }
    /// Change the settings of an agent.
    fn set(&self, agent: &str, from: &str, to: &str) {
        let file = self.root.join(format!(".brigade/agents/{agent}.md"));
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains(from), "{text}");
        fs::write(file, text.replace(from, to)).unwrap();
    }
}
const BUILD: &str = "Add discounts\nDO: echo half > fares.txt && git add . && git commit -qm 'Add discounts' && brigade send main 'Done, tests pass'";

#[test]
fn a_new_team_has_rules_and_one_file_for_each_agent() {
    let s = team();
    let agents = names(&s.root.join(".brigade/agents"));
    assert_eq!(
        agents,
        [
            "ios-dev.md",
            "ios-qa.md",
            "main.md",
            "web-dev.md",
            "web-qa.md"
        ]
    );
    assert!(s.refused("user", &["init"]).contains("already has a team"));
    let list = s.ok("user", &["list"]);
    assert!(list.starts_with("main: not open"), "{list}");
    assert!(
        list.contains("does: Builds and corrects code in ios"),
        "{list}"
    );
    // One repository does not need its name in front of each agent.
    let one = tempfile::tempdir().unwrap();
    fs::create_dir(one.path().join(".git")).unwrap();
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_brigade"))
        .arg("init")
        .env_remove("BRIGADE_ROOT")
        .current_dir(one.path())
        .output()
        .unwrap();
    assert!(run.status.success());
    let agents = names(&one.path().join(".brigade/agents"));
    assert_eq!(agents, ["dev.md", "main.md", "qa.md"]);
}

#[test]
fn an_agent_works_in_its_own_checkout_and_reports_to_main() {
    let s = team();
    fs::write(s.root.join(".brigade/TEAM.md"), "Prices are in cents.\n").unwrap();
    let said = s.ok("main", &["start", "web-dev", "--model", "small", BUILD]);
    assert!(said.contains("branch brigade/web-dev.1"), "{said}");
    s.until("report in main", || {
        s.heard("main")
            .contains("Message from web-dev:\nDone, tests pass")
    });
    assert!(s
        .heard("web-dev")
        .starts_with("Message from main:\nAdd discounts"));
    assert_eq!(s.file(".brigade/run/web-dev/models"), "small\n");
    let rules = s.file(".brigade/run/web-dev/brigade.instructions.md");
    assert!(!rules.contains("You are Brigade"));
    assert!(s
        .file(".brigade/run/main/brigade.instructions.md")
        .contains("You are Brigade"));
    for text in [
        "You are `web-dev`",
        "Prices are in cents.",
        "`brigade/web-dev.1`",
    ] {
        assert!(rules.contains(text), "{text} is missing in {rules}");
    }
    assert_eq!(
        s.git("web", &["show", "brigade/web-dev.1:fares.txt"]),
        "half"
    );
    assert!(!s.root.join("web/fares.txt").exists());
    // Another agent checks exactly this commit in a clean checkout.
    s.ok(
        "main",
        &[
            "start",
            "web-qa",
            "--at",
            "brigade/web-dev.1",
            "Check it\nDO: cat fares.txt > seen.txt",
        ],
    );
    s.until("the file in the checkout of QA", || {
        s.file(".brigade/worktrees/web-qa.1/seen.txt") == "half\n"
    });
    let log = s.ok("user", &["log"]);
    assert!(
        log.contains("main started web-dev:\n  Add discounts"),
        "{log}"
    );
    assert!(
        log.contains("web-dev to main:\n  Done, tests pass"),
        "{log}"
    );
    let again = s.refused("main", &["start", "web-dev", "More"]);
    assert!(again.contains("send it a message"), "{again}");
    let closed = s.refused("main", &["send", "ios-dev", "Hello"]);
    assert!(closed.contains("brigade start ios-dev"), "{closed}");
}

#[test]
fn a_person_opens_the_team_and_messages_wait_while_the_person_types() {
    let s = Stage::new(ROBOT);
    s.person_opens_the_team();
    s.until("question", || s.person_sees("Create the team? [Y/n]"));
    assert!(s.person_sees("without a question"));
    s.person_types(&["Enter"]);
    s.until("team", || {
        s.person_sees("ctrl+b → use keys") && s.person_sees("❯")
    });
    // The strip shows the brand, the team and the windows. The list shows all agents.
    s.until("strip", || {
        s.person_sees("⬢ Brigade") && s.person_sees("harbor") && s.person_sees("0 main")
    });
    s.until("agents", || {
        s.person_sees("ios-qa   Checks code changes in ios")
    });
    s.person_types(&["-l", "half a sentence"]);
    s.until("draft", || s.person_sees("❯ half a sentence"));
    let said = s.ok("web-dev", &["send", "main", "The contract changed"]);
    assert_eq!(said, "main gets it when its input line is free.");
    s.until("hint", || s.person_sees("1 message waits"));
    assert_eq!(s.heard("main"), "");
    s.person_types(&["C-u"]);
    s.until("message", || {
        s.heard("main").contains("Message from web-dev:")
    });
    s.until("rest", || s.heard("main").contains("The contract changed"));
    assert!(!s.heard("main").contains("half a sentence"));
    s.until("list without the hint", || {
        !s.person_sees("1 message waits")
    });
}

#[test]
fn a_question_of_main_waits_for_the_person_and_not_for_an_empty_chair() {
    let s = team();
    s.person_opens_the_team();
    s.until("list", || s.person_sees("click open") && s.person_sees("❯"));
    s.person_types(&["ASK", "Enter"]);
    s.until("question", || {
        s.person_sees("Copilot needs information.") && s.person_sees("asks you")
    });
    let said = s.ok("web-dev", &["send", "main", "Ready"]);
    assert_eq!(said, "main gets it when its input line is free.");
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(!s.heard("main").contains("Ready"));
    // The person leaves the team, so nobody answers.
    s.person_types(&["C-b", "d"]);
    s.until("note and message", || {
        let heard = s.heard("main");
        let note = heard.find("Automatic note: nobody is at the terminal");
        note.is_some_and(|n| heard[n..].contains("Message from web-dev:\nReady"))
    });
}

#[test]
fn main_hears_one_time_about_an_agent_that_stops_silently() {
    let s = team();
    s.ok(
        "main",
        &[
            "start",
            "web-dev",
            "Think\nDO: echo I cannot find the contract",
        ],
    );
    s.until("note", || {
        s.heard("main").contains(
            "web-dev stopped and did not answer this message from main:\n\"Think DO: echo",
        )
    });
    s.until("screen", || {
        let heard = s.heard("main");
        let screen = heard.split_once("This is the end of its screen:");
        screen.is_some_and(|(_, screen)| screen.contains("I cannot find the contract"))
    });
    std::thread::sleep(std::time::Duration::from_secs(5));
    assert_eq!(s.heard("main").matches("Automatic note").count(), 1);
    assert!(s.state("web-dev").starts_with("idle"));
}

#[test]
fn main_hears_nothing_about_a_message_that_needs_no_answer() {
    let s = team();
    let work = "Build\nDO: brigade send main 'Ready for the full check'";
    s.ok("main", &["start", "web-dev", work]);
    s.until("report", || s.heard("main").contains("Ready for"));
    let wait = "Wait until I confirm";
    s.ok("main", &["send", "--no-answer", "web-dev", wait]);
    s.until("message", || {
        s.heard("web-dev")
            .contains("Message from main:\nWait until")
    });
    std::thread::sleep(std::time::Duration::from_secs(6));
    assert!(!s.heard("main").contains("Automatic note"));
    // The next message needs an answer again.
    s.ok("main", &["send", "web-dev", "Run the full check"]);
    s.until("note", || {
        s.heard("main")
            .contains("this message from main:\n\"Run the full check\"")
    });
}

#[test]
fn the_team_knows_the_credits_of_all_its_sessions() {
    let s = team();
    let total = || {
        let list = s.ok("user", &["list"]);
        let (_, total) = list.split_once("total of all sessions: ")?;
        Some(total.replace("\n  ", ", "))
    };
    assert_eq!(total(), None);
    // The robot shows a number on its screen, and writes 2.5 credits for each session at its end.
    let show = "Build\nDO: echo ' ~/web   Session: 4 AIC used'";
    s.ok("main", &["start", "web-dev", show]);
    s.until("credits of an open session", || {
        total().as_deref() == Some("4.0 AIC, web-dev: 4.0 AIC")
    });
    assert!(s.state("web-dev").ends_with("4.0 AIC in this session"));
    s.ok("main", &["stop", "web-dev"]);
    assert_eq!(total().unwrap(), "2.5 AIC, web-dev: 2.5 AIC");
    // An open copy has its own line. Later, its credits belong to its agent.
    s.ok("main", &["start", "web-dev-2", show]);
    s.until("credits of a copy", || {
        total().as_deref() == Some("6.5 AIC, web-dev-2: 4.0 AIC, web-dev: 2.5 AIC")
    });
    s.ok("main", &["stop", "web-dev-2"]);
    assert_eq!(total().unwrap(), "5.0 AIC, web-dev: 5.0 AIC");
    // Nobody stops the main agent with a command, and its credits count too.
    let all = "7.5 AIC, web-dev: 5.0 AIC, main: 2.5 AIC";
    s.ok("user", &["stop", "--all"]);
    s.until("credits of main", || total().as_deref() == Some(all));
    s.person_opens_the_team();
    s.until("question", || {
        s.person_sees("Continue the last conversation?")
    });
    s.person_types(&["n", "Enter"]);
    s.until("total on the screen", || s.person_sees("total 7.5 AIC"));
    assert_eq!(total().unwrap(), all);
    assert!(s
        .ok("user", &["log"])
        .contains("main ended:\n  It used 2.5 AI credits."));
}

#[test]
fn stop_keeps_work_and_removes_what_nobody_needs() {
    let s = team();
    let checkouts = || names(&s.root.join(".brigade/worktrees"));
    s.ok("main", &["start", "web-dev", BUILD]);
    s.until("commit", || s.heard("main").contains("Done"));
    s.ok(
        "main",
        &["start", "web-qa", "--at", "brigade/web-dev.1", "Check it"],
    );
    assert_eq!(checkouts(), ["web-dev.1", "web-qa.1"]);
    let said = s.ok("main", &["stop", "web-dev"]);
    assert!(said.contains("brigade/web-dev.1 stays"), "{said}");
    s.ok("main", &["stop", "web-qa"]);
    assert_eq!(checkouts(), [""; 0]);
    assert_eq!(s.branches("web"), ["brigade/web-dev.1", "main"]);
    // The next work starts after the merge, and a merged branch goes.
    s.git("web", &["merge", "-q", "--ff-only", "brigade/web-dev.1"]);
    s.ok(
        "main",
        &["start", "web-dev", "Next\nDO: echo new > draft.txt"],
    );
    assert_eq!(s.branches("web"), ["brigade/web-dev.2", "main"]);
    s.until("draft", || {
        s.root
            .join(".brigade/worktrees/web-dev.2/draft.txt")
            .exists()
    });
    // A branch that is merged after its agent stopped goes with the team.
    s.ok("main", &["start", "ios-dev", BUILD]);
    s.until("iOS commit", || {
        s.heard("main").matches("Done").count() == 2
    });
    s.ok("main", &["stop", "ios-dev"]);
    s.git("ios", &["merge", "-q", "--ff-only", "brigade/ios-dev.1"]);
    let said = s.ok("user", &["stop", "--all"]);
    assert_eq!(s.branches("ios"), ["main"]);
    assert!(said.contains("files without a commit"), "{said}");
    assert_eq!(s.file(".brigade/worktrees/web-dev.2/draft.txt"), "new\n");
    assert!(s.state("main").starts_with("not open"));
}

#[test]
fn continue_opens_the_same_conversation_and_checkout() {
    let s = team();
    let new = s.refused("main", &["start", "web-dev", "--continue", "More"]);
    assert!(new.contains("no earlier conversation"), "{new}");
    s.ok("main", &["start", "web-dev", BUILD]);
    s.until("commit", || s.heard("main").contains("Done"));
    let said = s.ok("main", &["stop", "web-dev"]);
    assert!(said.contains("It used 2.5 AI credits."), "{said}");
    let work = "- Half must be 50\nDO: cat fares.txt > seen.txt";
    s.ok("main", &["start", "web-dev", "--continue", work]);
    s.until("the earlier file", || {
        s.file(".brigade/worktrees/web-dev.1/seen.txt") == "half\n"
    });
    let conversations = s.file(".brigade/run/web-dev/conversations");
    let ids: Vec<_> = conversations.lines().collect();
    assert!(ids.len() == 2 && ids[0] == ids[1], "{ids:?}");
    // Copilot reports 5 credits for the whole conversation now.
    let said = s.ok("main", &["stop", "web-dev"]);
    assert!(said.contains("It used 2.5 AI credits."), "{said}");
}

#[test]
fn a_new_model_in_the_file_of_main_applies_to_its_old_conversation() {
    let s = team();
    for (from, to) in [
        ("does:", "model: big\ndoes:"),
        ("model: big", "model: small"),
    ] {
        s.set("main", from, to);
        s.ok("user", &["start", "web-dev", "Wait"]);
        s.until("main", || {
            s.file(".brigade/run/main/models").contains(&to[7..10])
        });
        s.ok("user", &["stop", "--all"]);
    }
    assert_eq!(s.file(".brigade/run/main/models"), "big\nsmall\n");
    let conversations = s.file(".brigade/run/main/conversations");
    let ids: Vec<_> = conversations.lines().collect();
    assert!(ids.len() == 2 && ids[0] == ids[1], "{ids:?}");
}

#[test]
fn an_agent_for_a_part_of_a_repository_starts_in_that_part_of_its_checkout() {
    let s = team();
    fs::create_dir(s.root.join("web/api")).unwrap();
    fs::write(s.root.join("web/api/main.js"), "").unwrap();
    s.git("web", &["add", "."]);
    s.git("web", &["commit", "-qm", "Add the API"]);
    s.set("web-dev", "folder: \"web\"", "folder: web/api");
    s.ok("main", &["start", "web-dev", "Look\nDO: ls > seen.txt"]);
    s.until("the file", || {
        s.file(".brigade/worktrees/web-dev.1/api/seen.txt")
            .contains("main.js")
    });
}

#[test]
fn two_copies_of_one_agent_work_at_the_same_time() {
    let s = team();
    s.ok("main", &["start", "web-dev", "Wait"]);
    let hint = s.refused("main", &["start", "web-dev", "More"]);
    assert!(hint.contains("start a copy such as web-dev-2"), "{hint}");
    let said = s.ok("main", &["start", "web-dev-2", BUILD]);
    assert!(said.contains("branch brigade/web-dev-2.1"), "{said}");
    s.until("report", || {
        s.heard("main").contains("Message from web-dev-2:\nDone")
    });
    let rules = s.file(".brigade/run/web-dev-2/brigade.instructions.md");
    assert!(rules.contains("You are `web-dev-2`") && rules.contains("Commit your work"));
    assert!(!s.state("web-dev-2").starts_with("not open"));
    // A closed copy leaves the list, and its work stays.
    s.ok("main", &["stop", "web-dev-2"]);
    assert!(!s.ok("user", &["list"]).contains("web-dev-2: "));
    assert!(s.branches("web").contains(&"brigade/web-dev-2.1".into()));
    s.git("web", &["merge", "-q", "--ff-only", "brigade/web-dev-2.1"]);
    s.ok("user", &["stop", "--all"]);
    assert_eq!(s.branches("web"), ["main"]);
    assert!(s
        .refused("main", &["start", "main-2", "x"])
        .contains("no agent"));
}

#[test]
fn the_list_shows_the_open_tickets() {
    let s = team();
    let folder = s.root.join(".brigade/tickets");
    fs::create_dir(&folder).unwrap();
    let ticket = |name: &str, state: &str, title: &str| {
        let text = format!(
            "---\ntitle: {title}\nstate: {state}\nagent: web-dev-2\n---\nAs the user said.\n"
        );
        fs::write(folder.join(name), text).unwrap();
    };
    ticket("001-year.md", "done", "Show the year");
    ticket("002-balance.md", "building", "Fix: the balance of May");
    let list = s.ok("main", &["list"]);
    assert!(
        list.contains("open tickets:\n  002 building, web-dev-2: Fix: the balance of May"),
        "{list}"
    );
    assert!(!list.contains("Show the year"), "{list}");
    s.person_opens_the_team();
    s.until("tickets on the screen", || {
        s.person_sees("002 Fix: the balance of May") && s.person_sees("building   web-dev-2")
    });
    let list = s.pane(":list");
    let width = ["display-message", "-p", "-t", &list, "#{pane_width}"];
    s.until("the final width", || s.tmux(&width) == "50");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    // Everything fits, so the wheel moves nothing.
    let screen = || s.tmux(&["capture-pane", "-p", "-t", &list]);
    let before = screen();
    let wheel = |code: u8| s.person_uses_the_mouse(&format!("{code};140;9M"));
    wheel(64);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let mode = ["display-message", "-p", "-t", &list, "#{pane_in_mode}"];
    assert_eq!((s.tmux(&mode).as_str(), screen()), ("0", before));
    // A click opens the text of a ticket, and the next key belongs to the main agent.
    s.person_clicks("Fix: the balance");
    s.until("page", || {
        s.person_sees("Ticket 002") && s.person_sees("As the user said.")
    });
    s.person_types(&["Escape"]);
    s.until("end of the page", || !s.person_sees("As the user said."));
    s.person_types(&["-l", "half a sentence"]);
    s.until("draft", || s.person_sees("❯ half a sentence"));
    // Even one line for each ticket is too much now.
    for n in 3..60 {
        ticket(&format!("{n:03}-more.md"), "new", "One more");
    }
    s.until("hint", || {
        s.person_sees("▼") && s.person_sees("scroll: wheel") && !s.person_sees("059 One")
    });
    for _ in 0..12 {
        wheel(65);
    }
    s.until("end of the list", || {
        s.person_sees("▲") && s.person_sees("059 One more")
    });
}

#[test]
fn a_person_uses_the_list_with_the_mouse_and_the_keys() {
    let s = team();
    s.person_opens_the_team();
    s.until("list", || s.person_sees("click open"));
    s.ok("main", &["start", "web-dev", "Build the fares"]);
    s.until("agent", || {
        s.person_sees("Build the fares") && s.person_sees("1 web-dev")
    });
    let window = || {
        s.tmux(&[
            "display-message",
            "-p",
            "-t",
            "brigade-harbor",
            "#{window_name}",
        ])
    };
    s.person_clicks("Build the fares");
    s.until("window of web-dev", || window() == "web-dev");
    // The strip is in each window, and its tabs are open to a click.
    s.person_clicks("0 main");
    s.until("window of main", || window() == "main");
    s.person_clicks("ios-qa");
    s.until("answer", || {
        s.person_sees("ios-qa is not open. main opens it.")
    });
    // tmux reads an arrow immediately after `ctrl+b →` as a second command.
    s.person_types(&["C-b", "Right"]);
    s.until("keys", || s.person_sees("↑ ↓ select"));
    s.person_types(&["PageUp", "Down", "Enter"]);
    s.until("window of web-dev again", || window() == "web-dev");
}

#[test]
fn a_narrow_terminal_shows_the_list_in_its_own_window() {
    let s = team();
    s.person_opens_the_team();
    let places = || {
        let format = "#{window_name}/#{@agent}";
        s.tmux(&["list-panes", "-s", "-t", "brigade-harbor", "-F", format])
    };
    s.until("list", || s.person_sees("ctrl+b → use keys"));
    let resize = |x: &str| s.person(&["resize-window", "-x", x, "-y", "40"]);
    resize("50");
    s.until("two windows", || places() == "main/main\nteam/:list");
    // The main agent ends, and the next command opens it again.
    s.ok("main", &["start", "web-dev", "Wait"]);
    s.tmux(&["kill-pane", "-t", &s.pane("main")]);
    s.ok("web-dev", &["start", "ios-dev", "Wait"]);
    s.until("main again", || {
        let places = places();
        places.contains("main/main") && places.contains("team/:list")
    });
    s.ok("main", &["stop", "web-dev"]);
    s.ok("main", &["stop", "ios-dev"]);
    resize("150");
    s.until("one window", || places() == "main/main\nmain/:list");
    s.until("a useful width", || {
        let format = "#{@agent} #{pane_width}";
        let list = s.tmux(&["list-panes", "-s", "-t", "brigade-harbor", "-F", format]);
        list.contains(":list 50")
    });
}

#[test]
fn a_new_brigade_replaces_only_the_list_of_an_open_team() {
    let s = team();
    s.ok("main", &["start", "web-dev", "Wait"]);
    let programs = || {
        let list = s.tmux(&["list-panes", "-a", "-F", "#{@agent} #{pane_pid}"]);
        let mut list: Vec<_> = list.lines().map(str::to_owned).collect();
        list.sort();
        list
    };
    let before = programs();
    s.tmux(&["set-option", "-p", "-t", &s.pane(":list"), "@build", "old"]);
    s.ok("main", &["start", "ios-dev", "Wait"]);
    let mut after = programs();
    after.retain(|p| !p.starts_with("ios-dev"));
    assert_ne!(before[0], after[0], "the list is the same program");
    assert_eq!(before[1..], after[1..]);
    s.ok("main", &["stop", "ios-dev"]);
    s.ok("main", &["start", "ios-dev", "Wait"]);
    assert!(programs().contains(&after[0]), "the list started again");
}

#[test]
fn problems_are_visible_and_stay_with_one_agent() {
    let s = team();
    s.set(
        "web-dev",
        "worktree: true",
        "worktree: true\nargs: [--fail]",
    );
    let said = s.refused("main", &["start", "web-dev", "Build"]);
    assert!(said.contains("this robot is broken"), "{said}");
    assert_eq!(s.state("web-dev"), "ended with an error");
    assert!(s.ok("main", &["stop", "web-dev"]).starts_with("Stopped"));
    s.ok("main", &["start", "ios-dev", "Build"]);
    s.set("ios-dev", "does:", "dose:");
    let list = s.ok("user", &["list"]);
    assert!(
        list.contains("agents/ios-dev.md: unknown field `dose`"),
        "{list}"
    );
    s.ok(
        "main",
        &[
            "start",
            "web-qa",
            "Check\nDO: brigade send main 'I still work'",
        ],
    );
    s.until("message", || s.heard("main").contains("I still work"));
    // Everybody can stop an open agent, also with a mistake in its file.
    let said = s.ok("main", &["stop", "ios-dev"]);
    assert!(said.starts_with("Stopped ios-dev."), "{said}");
}

#[test]
fn a_message_for_the_user_is_a_notification() {
    let s = team();
    let ask = ["send", "user", "10 or 15 percent?\" & (quit)"];
    if cfg!(target_os = "macos") {
        s.program(
            "osascript",
            "#!/bin/bash\nprintf '%s\\n' \"$@\" > \"$(dirname \"$0\")/shown\"\n",
        );
        s.ok("main", &ask);
        let shown = fs::read_to_string(s.path("bin/shown")).unwrap();
        assert!(
            shown.ends_with("10 or 15 percent?\" & (quit)\nBrigade\n"),
            "{shown}"
        );
        return;
    }
    assert!(s.ok("main", &ask).contains("not at the terminal"));
    s.person_opens_the_team();
    s.until("list", || s.person_sees("click open"));
    // The person looks at another agent, and this file gets everything that the terminal gets.
    s.ok("main", &["start", "web-dev", "Build"]);
    s.person_types(&["C-b", "1"]);
    s.until("window of web-dev", || !s.person_sees("click open"));
    let file = s.path("terminal");
    s.person(&["pipe-pane", "-O", &format!("cat > '{}'", file.display())]);
    assert!(s.ok("main", &ask).contains("got a notification"));
    s.until("notification", || {
        let bytes = fs::read(&file).unwrap_or_default();
        String::from_utf8_lossy(&bytes).contains("\x1b]9;Brigade: 10 or 15 percent?\" & (quit)\x07")
    });
}
