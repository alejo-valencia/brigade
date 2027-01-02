# How Brigade works

Brigade opens terminals and carries messages. The agents make all decisions, and the rules are text. This page is for people who want to change Brigade or find the cause of a problem. To use Brigade, read the [README](../README.md) and the [guide](guide.md).

## Parts

| File | Job |
| --- | --- |
| `src/main.rs` | The commands |
| `src/team.rs` | The team files, `brigade init`, and the instructions for each session |
| `src/agents.rs` | Start, continue and stop an agent, with its Git worktree |
| `src/tmux.rs` | The tmux session, its windows, the strip at the top, and the typing into a terminal |
| `src/credits.rs` | The credits of the team and of each agent |
| `src/mail.rs` | Messages, messages that wait, and notes about silent agents |
| `src/tickets.rs` | Reads the tickets that agents write |
| `src/watch.rs` | The program beside the main agent: it shows the list, opens what you select, and delivers the messages that wait |
| `src/view.rs` | The lines of the list, and what a key or a click does. It knows no tmux, so its tests are fast |
| `src/page.rs` | A ticket as a page |
| `src/term.rs` | Colored lines, the keys and the mouse of a terminal |
| `src/templates/` | The default rules, and the text that each agent gets |

There is no background service, no database and no network port. tmux keeps the terminals open after you leave. tmux also knows which agents are open, so the list is correct after a crash too.

## Files in a workspace

```text
.brigade/
  TEAM.md                      your rules
  agents/<name>.md             your agents
  tickets/<number>-<name>.md   the tickets that your agents write
  messages.jsonl               the log: one line for each start, message, note and stop
  run/<name>/run.json          the last session: conversation, work, folder and branch
  run/<name>/brigade.instructions.md   the text that Copilot loads for this agent
  run/<name>/usage.json        the credits of a session that ended, until they are in the log
  run/waiting/                 messages that are not in a terminal yet
  worktrees/<name>.<number>/   the checkouts
```

`brigade init` writes a `.gitignore` file, so that you can commit `TEAM.md` and `agents/` without the other files.

## What happens when an agent starts

1. Brigade reads the file of the agent. It opens the tmux session if it is not open.
2. With `worktree: true`, it creates a Git worktree on a new branch `brigade/<name>.<number>`. The worktree starts at the present commit of the repository, or at `--at`.
3. It saves the work and a new conversation ID, and writes an entry in the log.
4. It opens a tmux window. The hidden command `brigade run-agent <name>` writes the instruction file and then becomes the Copilot process:

   ```text
   copilot --allow-all --session-id <id> --usage-output-file <file> --no-ask-user
           [--model <name>] [your args] --interactive "Message from main: ..."
   ```

5. After about one second, it checks that the program still runs. If not, it shows the error.

`--continue` uses the saved conversation ID and the same checkout again. A copy such as `dev-2` uses the file of `dev`, but it has its own session, checkout and branch. The dot in `brigade/dev.2` shows that this is the second work of `dev`, and not its copy.

The instruction file contains the text of `src/templates/agent.md`, then `TEAM.md`, then the text of the agent. Copilot loads it through `COPILOT_CUSTOM_INSTRUCTIONS_DIRS` as a part of the system prompt. Thus the rules stay when Copilot shortens a long conversation. The main agent does not get `--no-ask-user`, because you are at its terminal.

The main agent also gets `src/templates/brigade.md`, between the text for all agents and `TEAM.md`. This text makes it speak as Brigade and agree the team for each new task. It is a part of the program and not a file of the team, so each team has it after an update. A rule in `TEAM.md` is stronger than this text.

## What you see

**The strip at the top** is the status line of tmux with a format of our own (`status-format[0]`). It shows the brand, the team, and a tab for each window. `src/watch.rs` writes the state of an agent into the option `@state` of its window, and the number of tickets that wait for you into `@waits`. It writes only changes, because each one draws the screen again.

**The list** must always show all agents and all open tickets. So it has four forms. The first one has two lines for a title and free lines between the items. The last one has one line for each open agent and each ticket. The list uses the first form that fits. If even the last one is too long, the list scrolls, and its footer says how much is hidden and which keys to use. The last messages fill the space that is still free.

The list draws on the second screen of the terminal, which has no history. Thus the mouse wheel cannot move it by accident. After a click, the main agent gets the keyboard back.

**Under 90 columns**, for example on a phone, there is no space for two panes. Then the list moves to a window of its own with the name `team`, and comes back when the terminal is wide again.

**After an update of Brigade**, the next `brigade` or `brigade start` replaces the list of an open team. The agents are not interrupted.

## What happens to a message

1. `brigade send` writes the message to the log and to `run/waiting/`.
2. It reads the line with the cursor in the terminal of the receiver. If the input area is empty, it pastes the text and presses Enter. A busy agent reads the message during its present turn. An idle agent starts a new turn.
3. If you type there, or if a question form is open, the message waits. The list tries again each second. If nobody pressed a key in the team for 5 minutes, Brigade closes the form with Escape and sends the message with a note: the main agent must not guess the answers.
4. If there is a draft and you pressed no key in the team for 30 seconds, Brigade sets the draft aside and sends the message. Copilot gives the draft back.

A message for `user` is a notification of macOS. On other systems, Brigade writes the sequence OSC 9 into the terminal of the list, and tmux gives it to the terminal of each person who looks at the team. This also works through SSH. If nobody looks at the team, the sender is told so, and the message stays in the list.

Messages that wait for the same agent go together, so they start only one turn. Brigade removes control characters, because a terminal reads them as keys.

## What happens when an agent is silent

An agent owes an answer if the last log entry about it is work or a message *for* it. If it owes an answer and does nothing for 20 seconds after that entry, the sender gets a note with the message and the end of the screen. If the sender is not open, the main agent gets the note. This also reports errors that Copilot shows on its screen, for example a wrong model name or a lost connection.

Only the sender knows if a message needs an answer. `--no-answer` tells it to Brigade: then the message changes nothing in what the receiver owes. The receiver does not see this option. In the first three days with two real teams, 21 of 25 notes were not useful: 13 were about messages such as "wait until I confirm", and 8 came immediately after a message, because Brigade counted the quiet time before it. The other 4 reported a lost connection, always after a later message and not after the first work. So Brigade checks each message that does not have the option.

While a command runs in the background, Copilot changes its screen, so a long test is not silence.

## What happens when an agent stops

Brigade closes the window, reads the credits and writes them into the log. `git worktree remove` deletes the checkout only if it has no changed or new files. Git does not count ignored files, so they go with the checkout. The branch goes only if it is merged or has no commits of its own. In all other cases, the work stays and `brigade stop` tells you where it is.

## Where the credits come from

The total of the team has three parts:

- **Sessions that Brigade stopped:** the log has their credits, for example `It used 17.9 AI credits.`
- **Sessions that ended in another way,** for example if you left the main agent: Copilot wrote `usage.json`. The next start writes these credits into the log and deletes the file, so that they do not count two times.
- **Open sessions:** the footer of Copilot shows the credits. A question can hide the footer, so the list remembers the last number.

Copilot counts for a conversation. After `--continue`, `run.json` knows which part is in the log already. The total does not contain a session that ended so hard that Copilot wrote no file, for example after a power failure.

## Decisions

| Decision | Reason |
| --- | --- |
| Rules are text. The code does not check them | Agents can use their judgment, and you can change a rule in one minute. The earlier strict version enforced rules in code. Three of the five problems in its first full test came from that code, not from the agents |
| A message is typed into the terminal | It works for busy and idle sessions, and you see each message. The sender needs only a shell |
| Each developer works in its own Git worktree | Two agents in one folder overwrite each other's files. All worktrees share the branches of the repository, so QA can check a commit directly |
| Agents start with `--allow-all` | Nobody is at their terminals to answer a question |
| The main agent asks about the team before each new task | Each task needs different roles, and only the user knows how much a mistake costs. An earlier text had a fixed way with QA for each change |
| The main agent does not write code by default | With an earlier text, it worked alone and forgot the other rules in 3 of 4 trials. You can change this in `agents/main.md` |

## What the code expects from Copilot and tmux

These facts are true for Copilot CLI 1.0.129 and tmux 3.4 to 3.8. If a new version of Copilot causes a problem, run the test with the real CLI first.

| Fact | Used for |
| --- | --- |
| The input line starts with `❯` and is below a line of `─`. If Copilot knows the colors of the terminal, the line starts with `┃` and is in a colored box | Typing messages, and reading a screen without the input area |
| Enter during a turn adds the message to that turn | Messages for busy agents |
| Files named `*.instructions.md` with `applyTo: "**"` in `COPILOT_CUSTOM_INSTRUCTIONS_DIRS` become a part of the system prompt | The rules |
| `--session-id` starts a conversation or continues it | `--continue` |
| The usage file has the total of the conversation. Copilot writes it also after a hard stop | The credits of each session |
| The footer shows `Session: <number> AIC used`, the total of the conversation | The credits of open sessions |
| A question form has the title `Copilot needs information.` Escape closes it, and the turn continues | `asks you` in the list, and the end of a form that nobody answers |
| `ctrl+s` sets a draft aside | Drafts that somebody forgot |
| A word such as `@file` opens a list, and Enter selects an item | A space after each message closes the list |
| `COPILOT_MASCOT_BLINK=0` stops the animation in the header | The idle time of an agent |
| A new folder shows `Do you trust the files in this folder?` | Brigade answers it for the agents that it starts |
| Copilot shows `ctrl+c interrupt` below its input line while it works | The green point of the main agent |
| With `allow-passthrough all`, tmux sends a text between `ESC P tmux;` and `ESC \` to the terminal of the user. This needs tmux 3.4 | Notifications without macOS |

## Known limits

- An agent can forget or misunderstand a rule. Nothing stops it.
- Each program that runs as your user can send a message in the name of an agent. A message is not a proof.
- The list delivers messages that wait and reports silent agents. If you close it, run `brigade` again.
- A team works on one computer.

## Tests

`cargo test` starts a small robot instead of Copilot, in a private tmux server. It covers the start, messages, drafts, silent agents, checkouts, credits, errors, and the list with the mouse, the keys and a narrow terminal.

`cargo test --test copilot -- --ignored` starts the real Copilot CLI with a small model on your computer. It needs no account and no credits. It checks the facts in the table above that matter most: the rules in the system prompt, a message to a busy session, a message that ends with a file name, the trust question, a question form that nobody answers, and a continued conversation.

These tests do not show if real models follow the default rules. If you change a file in `src/templates/`, try it with real models before you publish it.

## Publish a version

1. Raise `version` in `Cargo.toml`, run `cargo build`, and push to `next`. When CI passes, push the same commit to `main`.
2. Describe what is new in the message of a tag, and push it: `git tag -a v0.6.0` and `git push origin v0.6.0`. The workflow `release.yml` builds and tests the program on four types of computers. Then it creates the release, with the checksums and the file for Homebrew (from `packaging/brigade.rb`).
3. Run `gh workflow run formula.yml --repo alejo-valencia/homebrew-tap`. It tests the installation on a Mac and on Linux, and publishes the new file. Without this step, it does this itself within one day.

A manual run of `release.yml` builds and tests the programs, and publishes nothing.
