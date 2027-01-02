# How Brigade works

Brigade is a queue. One program decides what happens next with each ticket, and it opens a normal Copilot session for each one. This page is for people who want to change Brigade or find the cause of a problem. To use Brigade, read the [README](../README.md) and the [guide](guide.md).

## The idea

A session of a good model finishes a whole task alone. Several agents for one task read the same things, talk with each other and cost much more. We measured this with version 0.5, which was such a team. But in four days of real work, its agents worked for some hours only. The rest was waiting: for a server, for a person, for a connection, for the test database. So Brigade now takes care of the time between the sessions.

| Who | Does what |
| --- | --- |
| The user | Writes wishes, and answers questions |
| `main`, a Copilot session | Turns wishes into tickets. It gets no messages from the agents, so it stays cheap |
| One agent for each ticket | Plans, builds and tests |
| The program | All that needs no judgment: order, locks, tests before a merge, merges, publishing, retries, limits |

## Parts

| File | Job |
| --- | --- |
| `src/main.rs` | The commands |
| `src/project.rs` | The settings, the rules, `brigade init`, and the instructions for each session |
| `src/tickets.rs` | Reads and writes tickets |
| `src/queue.rs` | The rules of the queue, as functions that only decide. They know no tmux and no files, so their tests are fast |
| `src/watch.rs` | The program of the list. Each second, it looks at everything, asks `queue.rs`, and does the next steps |
| `src/work.rs` | Starts and continues the session of a ticket |
| `src/report.rs` | What an agent says (`done`, `ask`, `wait`), and what the user says (`answer`, `tell`, `hold`, `drop`) |
| `src/git.rs` | Worktrees, rebase and merge |
| `src/shell.rs` | The commands from the settings, and the locks |
| `src/mail.rs` | The log, notifications, and texts that wait for a free input line |
| `src/tmux.rs` | The tmux session, its windows, the strip at the top, and the typing into a terminal |
| `src/board.rs`, `src/view.rs`, `src/page.rs`, `src/term.rs` | What a person sees: the sections, the lines of the list, a ticket as a page, and the terminal |
| `src/credits.rs` | AI credits |
| `src/old.rs` | Moves the files of version 0.5 |
| `src/templates/` | The first settings and rules, and the texts for `main` and for an agent |

There is no background service, no database and no network port. The list is the only program that runs all the time, in a tmux window.

## Files in a workspace

```text
.brigade/
  settings.yml                 your settings
  RULES.md                     your rules
  tickets/<number>-<name>.md   the tickets, with questions, answers and results
  log.jsonl                    one line for each event
  run/<number>/run.json        conversation, checkout, credits, question, wait
  run/<number>/*.log           the output of setup, check, publish and until
  run/<number>/brigade.instructions.md   the text that Copilot loads
  run/locks/                   the locks, with the ticket that has each one
  run/waiting/                 texts that are not in a terminal yet
  worktrees/<number>-<name>/   the checkouts
  old/                         the files of version 0.5
```

The line `state` in a ticket is the only place that says what happens with it. A word that Brigade does not know means "draft", so a mistake starts nothing. Each change of a ticket happens under one lock (`run/lock`) and in one step, because the list, the agents and the user write at the same time.

## The states

```text
draft ──▶ ready ──▶ working ──▶ publishing ──▶ done
            ▲          │  ▲          │
            │          ▼  │          │ failed
            ├──────── asks │         │
            ├──────── waits          │
            └────────────────────────┘
```

`ready` has two meanings: a new ticket starts, and a ticket with a conversation continues. After a question or a wait, a ticket is `ready` again and needs a free place, but it comes before new tickets. A ticket that is `working` without a window was interrupted, and it comes first.

## A session

1. `watch` chooses a ticket. `work.rs` creates a Git worktree on a new branch, from the branch that is open in the repository. This branch becomes the target of the merge.
2. It saves a new conversation ID and the first text: the ticket, and the results of the tickets before it.
3. It opens a tmux window. Its number is the number of the ticket. The hidden command `brigade run-agent` runs the setup command and then becomes the Copilot process:

   ```text
   copilot --allow-all --session-id <id> --usage-output-file <file> --no-ask-user
           --max-ai-credits <limit> [your args] [--model <name>] --interactive "Ticket 014: ..."
   ```

4. After `done`, `ask` or `wait`, the agent ends its turn and the window closes. To continue, the same command runs again with the same conversation ID. Brigade waits for the end of the old process first, because two programs must not write one conversation.

The instruction file has the text of `src/templates/agent.md` or `main.md`, then `RULES.md`. Copilot loads it through `COPILOT_CUSTOM_INSTRUCTIONS_DIRS` as a part of the system prompt, so it stays when Copilot shortens a long conversation.

## A merge

`brigade done` runs in the shell of the agent, so the agent sees each problem at once. It holds a lock for the repository during all steps:

1. Refuse if files are not committed.
2. `git rebase` on the target branch. With a conflict: go back, and tell the agent the files.
3. If something new was there: run `setup` again.
4. Run `check`. If it fails: the agent gets the last 60 lines and the path of all output.
5. Move the target branch with `git merge --ff-only` in the folder where it is open. Git refuses this if it would overwrite a file of the user.

So the state that was tested is exactly the state of the target branch after the merge.

## What `watch` does each second

| It sees | It does |
| --- | --- |
| A free place and a ticket that can start | Starts it |
| The trust question | Presses Enter |
| The window of a ticket that does not work any more | Closes it when it is quiet, after ten minutes at the latest |
| The dialog at the credit limit, or a conversation that is at its limit | Asks the user |
| An error of Copilot at the end of a quiet screen | Closes the session and continues it after 1, 2, 5, 10, 15 minutes. New tickets do not start during this time |
| A terminal that is quiet for one minute without a result | Types a note. The next ones come after 2 and 4 quiet minutes, then it asks the user |
| Three sessions of a ticket that ended within two minutes of their start | Asks the user |
| A wait whose time is over | Runs the `until` command in the background |
| A merged ticket with a publish command | Runs it, one for each repository at a time |
| A complete ticket | Removes its checkout and its branch. Git refuses this if work would be lost |

A quiet terminal is normal while `brigade done` or `brigade lock` runs. They hold a lock on `run/<number>/busy`, and then `watch` sends no notes.

## What you see

**The strip at the top** is the status line of tmux with a format of our own (`status-format[0]`). `watch` writes the state of a session into the option `@state` of its window, and the number of questions into `@asks`. It writes only changes, because each one draws the screen again.

**The list** has five forms, from much space to very little, and uses the first one that fits. Only if the shortest form is too long, it scrolls, and its footer says how. It draws on the second screen of the terminal, which has no history, so the mouse wheel cannot move it by accident. After a click, the user's session gets the keyboard back.

**Under 90 columns**, for example on a phone, the list moves to a window of its own with the name `queue`, and comes back when the terminal is wide again.

**A ticket** opens in a tmux popup. The popup is a small program that reads the file each second, and it writes an answer with the same function as `brigade answer`.

**Notifications** use macOS directly. On other systems, Brigade writes the sequence OSC 9 into the terminal of the list, and tmux gives it to the terminal of each person who looks at the queue, also through SSH.

## Texts for a running session

`brigade tell` keeps the text in `run/waiting/`, and `watch` types it. It reads the line with the cursor first. If the input area is empty, it pastes the text and presses Enter. A busy agent reads it during its present turn. If a person types there, the text waits. A draft without a key for 30 seconds is set aside, and Copilot gives it back later. Brigade removes control characters, because a terminal reads them as keys.

## Credits

Copilot counts for each conversation, and a ticket has one conversation. An open session shows its credits in its footer. At its end, Copilot writes `usage.json`. Brigade keeps the larger number in `run.json`. The credit limit counts the whole conversation too, and Copilot refuses to open a conversation that is above its limit. So "continue" in a question about credits means: the used credits plus `limit`.

## Decisions

| Decision | Reason |
| --- | --- |
| One agent for each ticket, without a planner and a reviewer | One session with a good model finished a task of 1,400 lines without a mistake in three of three runs. The team needed about ten times the credits for the same result |
| The program merges, and not an agent | The order, the tests and the merge need no judgment. With version 0.5, a third of the messages of one team's leader only said who could use the test database |
| `main` gets no messages | Each message starts a turn with the whole conversation. The user asks when he wants to know something |
| A question closes the session | It costs nothing while nobody is there, and its place is free. A conversation continues with everything that it knew |
| The wait has a command | The program can try it for days without a model |
| A failed publish goes back to the same agent | It knows the change, and it can see if the cause is in the code or outside |
| Small wishes are one ticket | A new session reads the project again, and this costs several credits before the first change |
| The rules are text, and the checks are code | You can change a sentence in one minute. But what must always be true belongs into `check` |
| Agents start with `--allow-all` | Nobody is there to answer |

## What the code expects from Copilot and tmux

These facts are true for Copilot CLI 1.0.129 and tmux 3.4 to 3.8. If a new version of Copilot causes a problem, run the test with the real CLI first.

| Fact | Used for |
| --- | --- |
| The input line starts with `❯` and is below a line of `─`. If Copilot knows the colors of the terminal, the line starts with `┃` and is in a colored box | Typing a text, and reading a screen without the input area |
| Enter during a turn adds the text to that turn | `brigade tell` |
| Files named `*.instructions.md` with `applyTo: "**"` in `COPILOT_CUSTOM_INSTRUCTIONS_DIRS` become a part of the system prompt | The texts for the sessions |
| `--session-id` starts a conversation or continues it | All continued work |
| `--max-ai-credits` counts the whole conversation. Above it, a session shows `Session limit reached`, and it does not open again with the same limit | The credit limit |
| The usage file has the total of the conversation. Copilot writes it also after a hard stop | Credits |
| The footer shows `Session: <number> AIC used` | Credits of open sessions |
| `ctrl+c interrupt` is below the input line while Copilot works | A quiet terminal that is not idle |
| Errors of the service contain `Execution failed`, `Failed to get response from the AI model` or `rate limit` | The later try |
| With the automatic model selection ("Copilot Fusion"), a small model reviews the end of a first turn, and a strong model continues if the review fails. The reviewer reads the text of the user and the outputs of the commands. The conversation is saved only after this | Each text for an agent says that a question or a wait is a good end. Without this, each one cost about 20 credits more. And a window closes only when it is quiet |
| `ctrl+s` sets a draft aside | Drafts that somebody forgot |
| A word such as `@file` opens a list, and Enter selects an item | A space after each text closes the list |
| `COPILOT_MASCOT_BLINK=0` stops the animation in the header | The quiet time |
| A new folder shows `Do you trust the files in this folder?` | Brigade answers it for its agents |
| With `allow-passthrough all`, tmux sends a text between `ESC P tmux;` and `ESC \` to the terminal of the user. This needs tmux 3.4 | Notifications without macOS |

## Known limits

- If you close the list, nothing starts or merges until you run `brigade` again. Agents that work continue their turn.
- The texts that show an error or a busy session are from the screen. A new version of Copilot can change them. Then a ticket becomes a question instead of a later try.
- After a crash, a session can forget what it learned in the turn that did not end. Its files and commits stay, and so does the ticket.
- An agent can forget a rule, and it can leave something out. Only `check` stops a merge.
- Each program that runs as your user can use the commands in the name of an agent.
- A queue works on one computer.

## Tests

`cargo test` starts a small robot instead of Copilot, in a private tmux server. It covers a whole list with merges, failed tests, conflicts, questions, waits, locks, publishing, crashes, a restart, the credit limit, silent agents, the move from version 0.5, and the list with the mouse, the keys and a narrow terminal.

`cargo test --test copilot -- --ignored` starts the real Copilot CLI with a small model on your computer. It needs no account and no credits. It checks the facts in the table above that matter most.

These tests do not show if real models write good tickets and use the commands. If you change a file in `src/templates/`, try it with real models before you publish it.

## Publish a version

1. Raise `version` in `Cargo.toml`, run `cargo build`, and push to `next`. When CI passes, push the same commit to `main`.
2. Describe what is new in the message of a tag, and push it: `git tag -a v0.7.0` and `git push origin v0.7.0`. The workflow `release.yml` builds and tests the program on four types of computers. Then it creates the release, with the checksums and the file for Homebrew (from `packaging/brigade.rb`).
3. Run `gh workflow run formula.yml --repo alejo-valencia/homebrew-tap`. It tests the installation on a Mac and on Linux, and publishes the new file. Without this step, it does this itself within one day.

A manual run of `release.yml` builds and tests the programs, and publishes nothing.
