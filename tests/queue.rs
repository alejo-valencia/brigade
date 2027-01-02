//! A queue in tmux with a robot instead of Copilot. No account and no credits.
mod common;
use common::*;
use std::{fs, thread::sleep, time::Duration};

/// It runs each line "DO: <command>" that it receives, prints each line "SAY: <text>", and writes
/// down everything that it hears. A line "WHEN <words> => <command>" runs later, when it hears these
/// words.
const ROBOT: &str = r#"#!/bin/bash
notes="${COPILOT_CUSTOM_INSTRUCTIONS_DIRS%%,*}"
while [ $# -gt 0 ]; do
  case "$1" in
    --interactive) first="$2"; shift ;;
    --session-id) echo "$2" >> "$notes/conversations"; shift ;;
    --usage-output-file) usage="$2"; shift ;;
    --model) echo "$2" >> "$notes/models"; shift ;;
    --max-ai-credits) echo "$2" >> "$notes/limits"; shift ;;
    --fail) echo "error: this robot is broken"; exit 1 ;;
  esac
  shift
done
trap 'n=$(wc -l < "$notes/conversations"); echo "{\"totalNanoAiu\":$((n * 2500000000))}" > "$usage"; exit' EXIT HUP
hear() {
  printf '%s\n' "$1" >> "$notes/heard"
  printf '\033[2J\033[H ctrl+c interrupt\n'
  grep '^WHEN ' <<< "$1" >> "$notes/when"
  printf '%s\n' "$1" | sed -n 's/^DO: //p' | while IFS= read -r line; do
    bash -c "$line" < /dev/null >> "$notes/said" 2>&1
  done
  while IFS= read -r rule; do
    words="${rule#WHEN }"; words="${words%% => *}"
    grep -v '^WHEN ' <<< "$1" | grep -qF "$words" && bash -c "${rule#* => }" < /dev/null >> "$notes/said" 2>&1
  done < "$notes/when"
  printf '\033[2J\033[H'
  printf '%s\n' "$1" | sed -n 's/^SAY: / /p'
}
touch "$notes/when"
[ -n "$first" ] && hear "$first"
# The sign has a line of its own, also if several lines arrive at the same moment.
while printf '\n❯ ' && IFS= read -r line; do hear "$line"; done
"#;
fn queue() -> Stage {
    let stage = Stage::new(ROBOT);
    stage.ok("user", &["init"]);
    stage
}
/// Add one line to a file, commit it, and finish.
fn build(file: &str, line: &str) -> String {
    format!("DO: echo '{line}' >> {file} && git add . && git commit -qm 'Change {file}'\nDO: brigade done '{file} has {line}'")
}
impl Stage {
    fn heard(&self, ticket: &str) -> String {
        self.file(&format!(".brigade/run/{ticket}/heard"))
    }
    /// What the commands of the robot printed.
    fn said(&self, ticket: &str) -> String {
        self.file(&format!(".brigade/run/{ticket}/said"))
    }
    fn add(&self, folder: &str, text: &str, more: &[&str]) {
        self.ok("user", &[&["add", "--in", folder, text], more].concat());
    }
    fn ticket(&self, number: &str) -> String {
        self.ok("user", &["show", number])
    }
    fn is(&self, number: &str, state: &str) -> bool {
        self.ticket(number).contains(&format!("\nstate: {state}\n"))
    }
    #[track_caller]
    fn until_is(&self, number: &str, state: &str) {
        self.until(&format!("{number} {state}"), || self.is(number, state));
    }
    /// Give a repository its commands.
    fn set(&self, repo: &str, commands: &str) {
        let file = self.root.join(".brigade/settings.yml");
        let text = fs::read_to_string(&file).unwrap();
        let from = format!("  \"{repo}\":\n");
        assert!(text.contains(&from), "{text}");
        fs::write(file, text.replace(&from, &format!("{from}{commands}"))).unwrap();
    }
    fn setting(&self, from: &str, to: &str) {
        let file = self.root.join(".brigade/settings.yml");
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains(from), "{text}");
        fs::write(file, text.replace(from, to)).unwrap();
    }
    fn open_windows(&self) -> Vec<String> {
        let list = self.tmux(&["list-panes", "-a", "-F", "#{@agent}"]);
        // Without a session, tmux prints an error.
        let list = list.lines().filter(|l| !l.contains(' '));
        let mut list: Vec<_> = list.map(str::to_owned).collect();
        list.sort();
        list
    }
    fn conversations(&self, ticket: &str) -> Vec<String> {
        let list = self.file(&format!(".brigade/run/{ticket}/conversations"));
        list.lines().map(str::to_owned).collect()
    }
}

#[test]
fn a_list_of_tickets_is_done_and_merged_without_help() {
    let s = queue();
    s.set("web", "    setup: echo ready > setup.txt && echo setup.txt >> \"$(git rev-parse --git-common-dir)/info/exclude\"\n    check: test -f setup.txt && ! grep -q wrong *.txt\n");
    let request = format!(
        "Add the fares\nPrices are in cents.\n{}",
        build("fares.txt", "half")
    );
    s.add("web", &request, &[]);
    s.add(
        "web",
        &format!("Add the stops\n{}", build("stops.txt", "north")),
        &[],
    );
    let next = "Use the fares\nDO: cat fares.txt > seen.txt && git add . && git commit -qm Seen\nDO: brigade done 'They are visible'";
    s.add("web", next, &["--after", "1"]);
    s.add(
        "ios",
        &format!("Add the icon\n{}", build("icon.txt", "blue")),
        &[],
    );
    let list = s.ok("user", &["list"]);
    assert!(
        list.contains("003 Use the fares\n      after 001"),
        "{list}"
    );
    assert!(list.contains("The queue is closed"), "{list}");
    s.ok("user", &["up"]);
    for number in ["1", "2", "3", "4"] {
        s.until_is(number, "done");
    }
    assert_eq!(s.git("web", &["show", "main:seen.txt"]), "half");
    // The files of the user's folder are up to date, and nothing else is left.
    assert_eq!(s.file("web/stops.txt"), "north\n");
    s.until("end of the checkouts", || {
        names(&s.root.join(".brigade/worktrees")).is_empty() && s.branches("web") == ["main"]
    });
    assert_eq!(s.git("web", &["status", "--porcelain"]), "");
    // The agent knows its ticket, its place, and the result of the ticket before it.
    let heard = s.heard("003");
    assert!(heard.starts_with("Ticket 003: Use the fares\n"), "{heard}");
    assert!(
        heard.contains("Its result:\n\nfares.txt has half"),
        "{heard}"
    );
    let text = s.file(".brigade/run/001/brigade.instructions.md");
    assert!(text.contains("# You do ticket 001") && text.contains("`brigade/001-add-the-fares`"));
    let list = s.ok("user", &["list"]);
    assert!(heard.contains("This turn is complete after one successful `brigade done`"));
    assert!(list.contains("Done (4):"), "{list}");
    assert!(
        list.contains("002 Add the stops (2.5 AIC)\n      stops.txt has north"),
        "{list}"
    );
    assert!(
        list.ends_with("Credits of this workspace: 10.0 AIC"),
        "{list}"
    );
    let log = s.ok("user", &["log"]);
    assert!(log.contains("001 merged: fares.txt has half"), "{log}");
}

#[test]
fn a_failed_test_or_a_conflict_goes_back_to_the_agent() {
    let s = queue();
    s.set("web", "    check: if grep wrong *.txt; then exit 1; fi\n");
    let wrong = "Write a file\nDO: echo wrong > a.txt && git add . && git commit -qm A\nDO: brigade done 'A file'\nDO: echo right > a.txt\nDO: brigade done 'A file'\nDO: git commit -qam B && brigade done 'A file is right'";
    s.add("web", wrong, &[]);
    s.ok("user", &["up"]);
    s.until_is("1", "done");
    let said = s.said("001");
    assert!(said.contains("It ended with code 1."), "{said}");
    assert!(
        said.contains("The end:\n\na.txt:wrong") || said.contains("The end:\n\nwrong"),
        "{said}"
    );
    assert!(
        said.contains("commit these files, or remove them"),
        "{said}"
    );
    assert!(said.contains("Your work is merged into `main`."), "{said}");
    assert_eq!(s.file("web/a.txt"), "right\n");
    // Both tickets start at the same commit and change the same line.
    let change = |word: &str, wait: &str| {
        format!("Write {word}\nDO: echo {word} > a.txt && git commit -qam {word}\nDO: {wait}\nDO: brigade done 'It is {word}'\nDO: git rebase main; echo both > a.txt; git add . && GIT_EDITOR=true git rebase --continue\nDO: brigade done 'It is both'")
    };
    let second = s.root.join("go");
    s.add(
        "web",
        &change(
            "one",
            &format!("until [ -f {} ]; do sleep 0.1; done", second.display()),
        ),
        &[],
    );
    s.add(
        "web",
        &build("a.txt", "two").replacen("DO:", "Write two\nDO:", 1),
        &[],
    );
    s.until_is("3", "done");
    fs::write(second, "").unwrap();
    s.until_is("2", "done");
    let said = s.said("002");
    assert!(
        said.contains("changes the same lines") || said.contains("change the same lines"),
        "{said}"
    );
    assert_eq!(s.file("web/a.txt"), "both\n");
    // The files of the user are never in danger.
    fs::write(s.root.join("web/a.txt"), "mine\n").unwrap();
    s.add(
        "web",
        &format!("Write three\n{}", build("a.txt", "three")),
        &[],
    );
    s.until("refusal", || {
        s.said("004").contains("They belong to the user")
    });
    assert_eq!(s.file("web/a.txt"), "mine\n");
}

#[test]
fn a_question_costs_nothing_until_the_answer() {
    let s = queue();
    s.setting("agents: 3", "agents: 1");
    let ask = "Show the price\nDO: echo draft > price.txt\nDO: brigade ask 'Which currency?' --recommend 'Euro'\nWHEN The user answers => cat price.txt; echo answered >> price.txt; git add .; git commit -qm Price; brigade done 'The price is visible'";
    s.add("web", ask, &[]);
    s.add(
        "web",
        &format!("Add the stops\n{}", build("stops.txt", "north")),
        &[],
    );
    let refused = s.refused("user", &["answer", "2"]);
    assert!(refused.contains("has no question"), "{refused}");
    s.ok("user", &["up"]);
    s.until_is("1", "asks");
    // Its place in the queue is free for the next ticket.
    s.until_is("2", "done");
    s.until("closed windows", || s.open_windows() == [":list"]);
    let list = s.ok("user", &["list"]);
    assert!(
        list.contains("Needs you (1):\n  001 Show the price"),
        "{list}"
    );
    assert!(
        list.contains("      Which currency?\n      Recommended: Euro"),
        "{list}"
    );
    let said = s.ok("user", &["answer", "1"]);
    assert_eq!(said, "001 continues with: Euro");
    s.until_is("1", "done");
    // The same conversation continues in the same checkout.
    let conversations = s.conversations("001");
    assert!(conversations.len() == 2 && conversations[0] == conversations[1]);
    assert_eq!(s.file("web/price.txt"), "draft\nanswered\n");
    let ticket = s.ticket("1");
    assert!(ticket.contains("## Question\n\nWhich currency?\n\n**Recommended:** Euro\n\n## Answer\n\nEuro\n\n## Result\n\nThe price is visible"), "{ticket}");
    if cfg!(target_os = "macos") {
        let text = "001 Show the price: Which currency?\nAll tickets are done.\n";
        s.until("notifications", || {
            fs::read_to_string(s.path("bin/shown")).unwrap() == text
        });
    }
}

#[test]
fn a_ticket_waits_for_something_outside_without_a_session() {
    let s = queue();
    let ready = s.root.join("ready");
    let wait = format!("Publish the page\nDO: brigade wait 'The server is down' --until 'test -f {}'\nWHEN so your wait is over => brigade done 'The page is online'", ready.display());
    s.add("web", &wait, &[]);
    s.add("web", "Look later\nDO: brigade wait 'The cache is old' --for 2s\nWHEN The time of your wait is over => brigade done 'The cache is new'", &[]);
    s.add(
        "web",
        "Look now\nDO: brigade wait 'Nothing' --until true\nDO: brigade done Ready",
        &[],
    );
    s.ok("user", &["up"]);
    s.until_is("1", "waits");
    s.until_is("2", "done");
    s.until_is("3", "done");
    assert!(s.said("003").contains("there is nothing to wait for"));
    let list = s.ok("user", &["list"]);
    assert!(
        list.contains("Waiting (1):\n  001 Publish the page (next look "),
        "{list}"
    );
    assert!(!s.open_windows().contains(&"001".to_owned()));
    fs::write(ready, "").unwrap();
    s.until_is("1", "done");
    assert!(s
        .heard("001")
        .contains("(The server is down). Continue with the ticket."));
}

#[test]
fn a_lock_is_for_one_ticket_at_a_time() {
    let s = queue();
    let both = s.root.join("both");
    for name in ["one", "two", "three"] {
        let file = both.display();
        let line = format!("Use the database {name}\nDO: brigade lock database -- 'echo start >> {file}; sleep 1; echo end >> {file}'\nDO: brigade done {name}");
        s.add("web", &line, &[]);
    }
    s.ok("user", &["up"]);
    for number in ["1", "2", "3"] {
        s.until_is(number, "done");
    }
    assert_eq!(fs::read_to_string(both).unwrap(), "start\nend\n".repeat(3));
    let said = ["001", "002", "003"].map(|n| s.said(n)).concat();
    assert!(said.contains(" uses database now."), "{said}");
    // The exit code of the command is the exit code of the lock.
    let code = s.run("user", &["lock", "database", "--", "sh", "-c", "exit 7"]);
    assert_eq!(code.status.code(), Some(7));
}

#[test]
fn a_failed_publish_goes_to_the_agent_and_the_others_wait() {
    let s = queue();
    let log = s.root.join("published");
    let (log, state) = (log.display(), s.root.join("state"));
    let state = state.display();
    s.set("web", &format!("    publish: if [ -f {state} ]; then git log -1 --format=%s >> {log}; else echo 'The server is full'; exit 1; fi\n"));
    let first = format!(
        "{}\nWHEN the publish command failed => touch {state}; brigade done 'The server has space'",
        build("a.txt", "a")
    );
    s.add("web", &format!("Add a\n{first}"), &[]);
    s.ok("user", &["up"]);
    s.until("published", || s.file("published").contains("Change a.txt"));
    s.until_is("1", "done");
    let heard = s.heard("001");
    assert!(
        heard.contains("It ended with code 1.") && heard.contains("The server is full"),
        "{heard}"
    );
    let shown = s.ok("user", &["log"]);
    assert!(
        shown.contains("001 not published") && shown.contains("001 published"),
        "{shown}"
    );
    s.add("web", &format!("Add b\n{}", build("b.txt", "b")), &[]);
    s.until_is("2", "done");
    assert!(s.file("published").ends_with("Change b.txt\n"));
}

#[test]
fn work_continues_after_a_crash_and_after_a_restart() {
    let s = queue();
    // Without this file, the robot has nothing to do any more. It goes away with the test.
    let works = s.root.join("works");
    let work = format!("Build\nDO: echo half > a.txt\nDO: touch {0}\nDO: while [ -f {0} ]; do sleep 0.1; done\nWHEN Your session ended before => cat a.txt; git add .; git commit -qm A; brigade done Ready", works.display());
    s.add("web", &work, &[]);
    s.ok("user", &["up"]);
    s.until("work", || works.exists());
    // The list does not remind a busy agent.
    s.tmux(&["kill-pane", "-t", &s.pane("001")]);
    s.until_is("1", "done");
    assert_eq!(s.file("web/a.txt"), "half\n");
    let conversations = s.conversations("001");
    assert!(conversations.len() == 2 && conversations[0] == conversations[1]);

    fs::remove_file(&works).unwrap();
    s.add("ios", &work, &[]);
    s.until("more work", || works.exists());
    let said = s.ok("user", &["stop"]);
    assert!(said.contains("continue at the next start"), "{said}");
    assert_eq!(s.open_windows(), [""; 0]);
    assert!(s.is("2", "working"));
    assert!(s.ok("user", &["list"]).contains("continues soon"));
    s.ok("user", &["up"]);
    s.until_is("2", "done");
    assert_eq!(s.file("ios/a.txt"), "half\n");
}

#[test]
fn a_ticket_that_the_user_stops_during_its_tests_is_not_merged() {
    let s = queue();
    let (started, go) = (s.root.join("started"), s.root.join("go"));
    s.set(
        "web",
        &format!(
            "    check: touch {}; until [ -f {} ]; do sleep 0.1; done\n",
            started.display(),
            go.display()
        ),
    );
    s.add("web", &format!("Add a\n{}", build("a.txt", "a")), &[]);
    s.ok("user", &["up"]);
    s.until("tests", || started.exists());
    let list = s.ok("user", &["list"]);
    assert!(list.contains("tests and merges its work"), "{list}");
    s.ok("user", &["hold", "1"]);
    fs::write(&go, "").unwrap();
    s.until("closed window", || s.open_windows() == [":list"]);
    sleep(Duration::from_secs(2));
    assert!(s.is("1", "draft") && !s.root.join("web/a.txt").exists());
    // A window of the user does not stop a ticket with the same number.
    s.tmux(&["new-window", "-d", "-t", "brigade-harbor:1", "sleep 600"]);
    s.ok("user", &["ready", "1"]);
    s.until("its window", || {
        s.open_windows().contains(&"001".to_owned())
    });
}

#[test]
fn a_silent_agent_gets_a_note() {
    let s = queue();
    s.add(
        "web",
        "Think\nWHEN Your turn ended, but this ticket => brigade done Ready",
        &[],
    );
    s.ok("user", &["up"]);
    s.until_is("1", "done");
    // The first one is in the rule of the robot.
    assert_eq!(s.heard("001").matches("Your turn ended").count(), 2);
}

#[test]
fn problems_of_copilot_end_by_themselves_or_reach_the_user() {
    let s = queue();
    s.add("web", "Build\nSAY: Execution failed: Failed to get response from the AI model\nWHEN A problem of Copilot => brigade done Ready", &[]);
    s.ok("user", &["up"]);
    s.until_is("1", "done");
    let log = s.ok("user", &["log"]);
    assert!(
        log.contains("001 waits: Execution failed: Failed to get"),
        "{log}"
    );
    // At the credit limit, the user decides.
    s.add("web", "Build more\nSAY: Session: 201 AIC used\nSAY: Session limit reached\nWHEN Continue. => brigade done Ready", &[]);
    s.until_is("2", "asks");
    let list = s.ok("user", &["list"]);
    assert!(
        list.contains("This ticket used 201.0 AIC, and its limit is 200 AIC. Continue?"),
        "{list}"
    );
    s.ok("user", &["answer", "2"]);
    s.until_is("2", "done");
    assert_eq!(s.file(".brigade/run/002/limits"), "200\n401\n");
    // A program that cannot start is a question after some tries.
    s.setting("# args: []", "args: [--fail]");
    s.add("web", "Build again", &[]);
    s.until_is("3", "asks");
    assert!(s.ticket("3").contains("this robot is broken"));
    s.setting("args: [--fail]", "args: []");
    s.ok(
        "user",
        &["answer", "3", "It is corrected\nDO: brigade done Ready"],
    );
    s.until_is("3", "done");
}

#[test]
fn a_ticket_that_cannot_start_asks_the_user_and_the_others_work() {
    let s = queue();
    s.git("web", &["checkout", "-q", "--detach"]);
    s.add("web", &format!("Add a\n{}", build("a.txt", "a")), &[]);
    s.add("ios", &format!("Add b\n{}", build("b.txt", "b")), &[]);
    s.ok("user", &["up"]);
    s.until_is("2", "done");
    s.until_is("1", "asks");
    assert!(s.ticket("1").contains("the repository must be on a branch"));
    s.git("web", &["checkout", "-q", "main"]);
    s.ok("user", &["answer", "1"]);
    s.until_is("1", "done");
    assert_eq!(s.file("web/a.txt"), "a\n");
}

#[test]
fn the_user_changes_the_queue() {
    let s = queue();
    for wrong in [
        &["add", "No folder"][..],
        &["add", "--in", "web", " \n "],
        &["add", "--in", "web", "x", "--after", "9"],
        &["add", "--in", "nowhere", "x"],
        &["done", "x"],
    ] {
        s.refused("user", wrong);
    }
    s.add("web", "An idea", &["--draft"]);
    s.add("web", "Build\nDO: brigade add 'The colors are wrong'\nDO: echo a > a.txt; git add .; git commit -qm A", &[]);
    s.add(
        "web",
        "Look\nDO: cat a.txt\nDO: brigade done Ready",
        &["--after", "2"],
    );
    s.ok("user", &["up"]);
    s.until("draft of the agent", || {
        s.ok("user", &["list"]).contains("004 The colors are wrong")
    });
    assert!(s.is("4", "draft") && s.is("1", "draft"));
    assert!(s.ticket("4").contains("folder: web"));
    s.until("commit", || {
        s.branches("web").len() == 2
            && s.git("web", &["log", "-1", "--format=%s", "brigade/002-build"]) == "A"
    });
    // A text of the user goes into the open session.
    s.ok("user", &["tell", "2", "Blue, and not red\nDO: echo told"]);
    s.until("text", || s.said("002").contains("told"));
    assert!(s.heard("002").contains("The user says:\nBlue, and not red"));
    let said = s.ok("user", &["hold", "2"]);
    assert!(said.contains("`brigade ready 002` continues it"), "{said}");
    s.until("closed window", || s.open_windows() == [":list"]);
    s.ok("user", &["tell", "2", "WHEN Green => echo more"]);
    s.ok("user", &["tell", "2", "Green"]);
    s.ok("user", &["ready", "2"]);
    s.until("both texts", || s.said("002").contains("more"));
    let said = s.ok("user", &["drop", "2"]);
    assert!(
        said.contains("stay on the branch brigade/002-build"),
        "{said}"
    );
    assert!(
        said.contains("003 comes after it, so it is a draft now"),
        "{said}"
    );
    s.until("end of the checkout", || {
        names(&s.root.join(".brigade/worktrees")).is_empty()
    });
    assert_eq!(s.branches("web"), ["brigade/002-build", "main"]);
    s.ok("user", &["ready", "3", "1"]);
    s.until_is("3", "done");
    assert!(s
        .refused("user", &["tell", "3", "x"])
        .contains("--after 003"));
}

#[test]
fn work_without_a_checkout_changes_the_folder_itself() {
    let s = queue();
    fs::create_dir(s.root.join("web/api")).unwrap();
    fs::write(s.root.join("web/api/main.js"), "").unwrap();
    s.git("web", &["add", "."]);
    s.git("web", &["commit", "-qm", "Add the API"]);
    s.add(
        ".",
        "Look at the server\nDO: pwd > place.txt\nDO: brigade done Ready",
        &[],
    );
    s.add(
        "web",
        "Look at the files\nDO: pwd > place.txt\nDO: brigade done Ready",
        &["--no-checkout"],
    );
    // A folder can be a part of a repository.
    s.add("web/api", "Look at the API\nDO: ls > seen.txt; git add .; git commit -qm Seen\nDO: brigade done Ready", &[]);
    s.ok("user", &["up"]);
    for number in ["1", "2", "3"] {
        s.until_is(number, "done");
    }
    assert!(s.file("place.txt").trim_end().ends_with("/harbor"));
    assert!(s.file("web/place.txt").trim_end().ends_with("/harbor/web"));
    assert!(s.file("web/api/seen.txt").contains("main.js"));
}

#[test]
fn a_person_opens_the_queue_and_uses_the_list() {
    let s = Stage::new(ROBOT);
    s.person_opens_the_queue();
    s.until("question", || s.person_sees("Continue? [Y/n]"));
    assert!(s.person_sees("without a question"));
    s.person_types(&["Enter"]);
    s.until("empty list", || {
        s.person_sees("No tickets yet.") && s.person_sees("❯")
    });
    assert!(s.person_sees("⬢ Brigade") && s.person_sees("harbor") && s.person_sees("0 main"));
    let text = s.file(".brigade/run/main/brigade.instructions.md");
    assert!(
        text.contains("# You are Brigade") && text.contains("- `ios`: check: none"),
        "{text}"
    );
    s.add("web", "Show the price\nAs the user said.\nDO: brigade ask 'Which currency?' --recommend 'Euro'\nWHEN answers => sleep 600", &[]);
    s.until("question in the list", || {
        s.person_sees("Needs you")
            && s.person_sees("Recommended: Euro")
            && s.person_sees("1 question for you")
    });
    // A click opens the ticket, and the person can answer there.
    s.person_clicks("Which currency?");
    s.until("page", || {
        s.person_sees("Ticket 001") && s.person_sees("accept the recommendation")
    });
    s.person_types(&["-l", "Yen, júst"]);
    s.until("answer", || s.person_sees("❯ Yen, júst"));
    s.person_types(&["BSpace", "Enter"]);
    s.until("work", || {
        s.person_sees("1 show-the-price") && s.person_sees("1 of 3")
    });
    assert!(s.ticket("1").contains("## Answer\n\nYen, jús\n"));
    assert!(!s.person_sees("question for you"));
    // The credits of the user's session count too.
    s.person_types(&["-l", "SAY: Session: 40 AIC used"]);
    s.person_types(&["Enter"]);
    s.until("credits", || s.person_sees("total 42.5 AIC"));
    // The next key belongs to the user's session.
    s.person_types(&["-l", "half a sentence"]);
    s.until("draft", || s.person_sees("❯ half a sentence"));
    let window = || {
        s.tmux(&[
            "display-message",
            "-p",
            "-t",
            "brigade-harbor",
            "#{window_index}",
        ])
    };
    s.person_clicks("Show the price");
    s.until("window of the ticket", || window() == "1");
    s.person_clicks("0 main");
    s.until("window of main", || window() == "0");
    // tmux reads an arrow immediately after `ctrl+b →` as a second command.
    s.person_types(&["C-b", "Right"]);
    s.until("keys", || s.person_sees("↑ ↓ select"));
    s.person_types(&["Enter"]);
    s.until("window of the ticket again", || window() == "1");
}

#[test]
fn a_narrow_terminal_shows_the_list_in_its_own_window() {
    let s = queue();
    s.person_opens_the_queue();
    let places = || {
        let format = "#{window_index}/#{@agent}";
        s.tmux(&["list-panes", "-s", "-t", "brigade-harbor", "-F", format])
    };
    s.until("list", || s.person_sees("No tickets yet."));
    s.until("both", || places() == "0/main\n0/:list");
    let resize = |x: &str| s.person(&["resize-window", "-x", x, "-y", "40"]);
    resize("50");
    s.until("two windows", || places() == "0/main\n9999/:list");
    s.until("the tab", || s.person_sees("  queue"));
    assert!(!s.person_sees("9999"));
    // The user closes the session, and the work continues. The list can open it again.
    s.add("web", "Wait", &[]);
    s.until("work", || places().contains("1/001"));
    s.tmux(&["kill-pane", "-t", &s.pane("main")]);
    s.tmux(&["select-window", "-t", "brigade-harbor:9999"]);
    s.until("keys", || s.person_sees("m main"));
    s.person_types(&["m"]);
    s.until("main again", || places() == "0/main\n1/001\n9999/:list");
    resize("150");
    s.until("one window", || places() == "0/main\n0/:list\n1/001");
    s.until("a useful width", || {
        let format = "#{@agent} #{pane_width}";
        let list = s.tmux(&["list-panes", "-s", "-t", "brigade-harbor", "-F", format]);
        list.contains(":list 50")
    });
}

#[test]
fn the_queue_closes_with_the_user_only_if_nothing_is_open() {
    let s = queue();
    s.person_opens_the_queue();
    s.until("list", || {
        s.person_sees("No tickets yet.") && s.person_sees("❯")
    });
    s.add(
        "web",
        "Wait\nDO: until [ -f go ]; do sleep 0.1; done\nDO: brigade done Ready",
        &["--no-checkout"],
    );
    s.until_is("1", "working");
    s.tmux(&["kill-pane", "-t", &s.pane("main")]);
    sleep(Duration::from_secs(3));
    assert_eq!(s.open_windows(), ["001", ":list"]);
    fs::write(s.root.join("web/go"), "").unwrap();
    s.until("end", || s.open_windows().is_empty());
    assert!(s.is("1", "done"));
}

#[test]
fn a_new_brigade_replaces_only_the_list() {
    let s = queue();
    s.add("web", "Wait", &[]);
    s.ok("user", &["up"]);
    s.until("work", || s.open_windows() == ["001", ":list"]);
    let program = |name: &str| {
        let format = "#{@agent} #{pane_pid}";
        let list = s.tmux(&["list-panes", "-a", "-F", format]);
        let found = list.lines().find(|l| l.starts_with(name));
        found.unwrap().to_owned()
    };
    let (list, ticket) = (program(":list"), program("001"));
    s.ok("user", &["up"]);
    assert_eq!(program(":list"), list);
    s.tmux(&["set-option", "-p", "-t", &s.pane(":list"), "@build", "old"]);
    s.ok("user", &["up"]);
    assert_ne!(program(":list"), list);
    sleep(Duration::from_secs(3));
    assert_eq!(program("001"), ticket);
}

#[test]
fn a_team_of_an_older_brigade_becomes_a_queue() {
    let s = Stage::new(ROBOT);
    let dir = s.root.join(".brigade");
    fs::create_dir_all(dir.join("agents")).unwrap();
    fs::create_dir_all(dir.join("tickets")).unwrap();
    fs::write(dir.join("TEAM.md"), "Rules").unwrap();
    fs::write(dir.join("agents/main.md"), "x").unwrap();
    fs::write(dir.join("messages.jsonl"), "{\"at\":1,\"kind\":\"stop\",\"from\":\"main\",\"to\":\"dev\",\"text\":\"It used 12.5 AI credits.\"}\n").unwrap();
    for (name, state) in [
        ("001-a", "done"),
        ("002-b", "ready"),
        ("003-c", "waiting for you"),
    ] {
        let text = format!("---\ntitle: {name}\nstate: {state}\nagent: dev\n---\n\nText\n");
        fs::write(dir.join(format!("tickets/{name}.md")), text).unwrap();
    }
    s.person_opens_the_queue();
    s.until("question", || {
        s.person_sees("a team of an older Brigade") && s.person_sees("Continue?")
    });
    s.person_types(&["Enter"]);
    s.until("drafts", || {
        s.person_sees("Drafts") && s.person_sees("003 003-c")
    });
    assert!(s.is("1", "done") && s.is("2", "draft") && s.is("3", "draft"));
    assert_eq!(s.file(".brigade/old/TEAM.md"), "Rules");
    assert!(s
        .ok("user", &["list"])
        .contains("Credits of this workspace: 12.5 AIC"));
    s.add("web", "New", &[]);
    assert!(s.ticket("4").contains("title: New"));
}
