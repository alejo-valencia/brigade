# Guide

The details of Brigade: the screen, the tickets, the settings, the rules, the commands and the cost. To see what Brigade is and to install it, read the [README](../README.md).

- [Install and update](#install-and-update)
- [The first start](#the-first-start)
- [The screen and the keys](#the-screen-and-the-keys)
- [Write a list](#write-a-list)
- [Tickets](#tickets)
- [What happens with a ticket](#what-happens-with-a-ticket)
- [Settings](#settings)
- [Rules](#rules)
- [Commands](#commands)
- [What it costs](#what-it-costs)
- [Use it on a server](#use-it-on-a-server)
- [Change from version 0.5](#change-from-version-05)
- [Requirements and limits](#requirements-and-limits)
- [Work on Brigade](#work-on-brigade)

## Install and update

With [Homebrew](https://brew.sh), on a Mac or on Linux. It also installs tmux:

```sh
brew install alejo-valencia/tap/brigade
brew upgrade brigade        # later, for a new version
```

After an update, run `brigade` one time. It replaces the list and does not interrupt the agents.

### Install without Homebrew

Install tmux 3.4 or newer, for example with `sudo apt install tmux`. Then take the program from the [newest release](https://github.com/alejo-valencia/brigade/releases/latest):

```sh
mkdir -p ~/.local/bin
curl -fsSL https://github.com/alejo-valencia/brigade/releases/latest/download/brigade-linux-x86_64.tar.gz | tar -xz -C ~/.local/bin brigade
```

The other files are `brigade-linux-arm64.tar.gz`, `brigade-macos-arm64.tar.gz` (Apple silicon) and `brigade-macos-x86_64.tar.gz` (Intel). The folder `~/.local/bin` must be in your `PATH`. Run the command again for a new version.

With [Rust](https://rustup.rs), you can also build the newest code:

```sh
cargo install --locked --git https://github.com/alejo-valencia/brigade
```

## The first start

Go to one repository, or to a folder that contains several, and run `brigade`. The first time, it finds your repositories and writes `.brigade/settings.yml`. Look at the commands in this file before you give it a large list:

```yaml
repositories:
  "web":
    setup: npm ci
    check: npm test
    # publish: git push
```

`check` is the important line. Brigade runs it before each merge, so it decides what gets into your branch. Without it, nothing is tested.

## The screen and the keys

On the left is a Copilot session with the name `main`. You talk with it, and it writes the tickets. On the right is the list of all tickets:

<p align="center">
  <img src="assets/screen.png" alt="Brigade in a terminal. The session of the user is on the left. The list on the right shows which tickets need the user, work, wait, come next and are done.">
</p>

| Part of the list | Tickets in it |
| --- | --- |
| Needs you | The agent has a question. You see the question and the answer that it recommends |
| Working | An agent works on it now. You see the time and the AI credits |
| Waiting | Something outside is not ready, or the publish command runs |
| Next | Ready to start, as soon as there is a free place, or after the tickets that it needs |
| Drafts | Ideas, and problems that an agent found. They start only if you want it |
| Done | The result in one line |

The list shows less text if there is less space, so you see everything that is open without scrolling.

| To | Do this |
| --- | --- |
| Read a ticket, or answer its question | Click it. Type your answer, or press only <kbd>enter</kbd> to accept the recommendation |
| Watch an agent, or talk with it | Click its ticket under "Working", or its tab at the top. Or press <kbd>ctrl</kbd>+<kbd>b</kbd> and then the number of the ticket, from 1 to 9 |
| Go back | Click `0 main` at the top, or press <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>0</kbd> |
| Use the list with the keyboard | <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>→</kbd>. The arrows select, <kbd>enter</kbd> opens, <kbd>esc</kbd> goes back |
| Leave | <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>d</kbd>. The work continues, and `brigade` brings you back |

In each window, a yellow note at the top says how many questions wait for you. You also get a notification for a new question, and when all tickets are done. On a narrow terminal, for example a phone, the list has its own tab with the name `queue`.

## Write a list

Write to `main` what you want, one thing or twenty, in any form and language. It makes tickets from it and tells you what it decided. You can leave immediately, and you can add more at any time.

- **Small wishes** for the same repository become one ticket together, because each new session costs something.
- **Large wishes** become tickets of their own. They run at the same time if they do not need each other.
- **A very large task** becomes a few steps that run one after the other. Each step gets a fresh agent and the result of the step before.

Say what matters to you: how it must behave, what must not change, and how you will check it. Say also what an agent may decide alone.

You do not need `main` for this. `brigade add` puts a ticket into the queue from any terminal or script, and costs no credits:

```sh
brigade add "The total of May is wrong: it counts refunds two times"
```

## Tickets

A ticket is a file in `.brigade/tickets`, for example `014-fix-the-total-of-may.md`:

```markdown
---
title: Fix the total of May
state: ready
folder: web
after: [012, 013]
---

The total counts refunds two times. ...

Done when:
- The total of May 2026 is 1,204.50.
- A test covers a month with a refund.
```

| Setting | Meaning |
| --- | --- |
| `state` | Brigade writes it: `draft`, `ready`, `working`, `asks`, `waits`, `publishing`, `done` or `dropped` |
| `folder` | Where the work is, from the folder that contains `.brigade` |
| `after` | Start it when these tickets are merged |
| `first: yes` | Start it before all others |
| `checkout: no` | Work in the folder itself, for example for a live system. Such tickets of one folder run one after the other |
| `model` | A Copilot model for this ticket |

Questions, your answers and the result come at the end of the same file. So each ticket is also the history of a change.

## What happens with a ticket

1. **Start.** Brigade creates a Git worktree and a branch such as `brigade/014-fix-the-total-of-may`, from the branch that is open in your repository. It runs `setup` and opens a Copilot session with the ticket. Your own files stay as they are.
2. **Work.** One agent plans, builds and tests. No other agent checks its work: your tests do.
3. **Merge.** The agent runs `brigade done`. Brigade puts its commits on top of the newest state of your branch and runs `check` there. Only if it passes, the work is merged. If not, or if two tickets changed the same lines, the agent gets the reason and corrects it. Merges of one repository happen one after the other.
4. **Publish.** If there is a `publish` command, Brigade runs it after the merge. If it fails, the same agent gets the output and finds the cause.

If something goes wrong on the way:

| Problem | What Brigade does |
| --- | --- |
| Only you can decide something | The agent asks with a recommendation and closes. It uses no credits and no place in the queue until you answer, and then it continues with everything that it knew |
| A service is down, or a long job must end | The agent gives Brigade a command that succeeds when it is ready. Brigade tries it after 1, 2, 5, 10 and then each 15 minutes, without credits. After 7 days it asks you |
| Copilot has no connection, or you reached a rate limit | Brigade continues the session later, with the same times. New tickets wait |
| The computer restarts, or a session crashes | `brigade` continues each open ticket in the same conversation and checkout. The agent can forget what it learned in the last turn, but its files and commits stay |
| An agent stops and does not say why | It gets a note, three times at most. Then you get a question with the end of its screen |
| A ticket reaches its credit limit | You decide if it can continue |
| Your own files are in the way of a merge | Nothing is overwritten. The agent asks you |

## Settings

`.brigade/settings.yml`:

```yaml
agents: 3              # tickets that run at the same time
limit: 200             # AI credits for one ticket, before Brigade asks you
model: gpt-6.2-sol     # without it, your Copilot settings decide
args: [--deny-tool=shell(git push)]          # more options of the Copilot CLI for the tickets
main_args: [--reasoning-effort, medium]      # the same for `main`

repositories:
  "web":
    setup: npm ci
    check: npm test
    publish: git push && npm run deploy
```

- The commands run with `sh` in the folder of the repository or of its checkout. They must end by themselves and give an exit code. `check` can take one hour and `publish` six hours.
- Files that Git ignores, such as `.env`, are not in a new checkout. Copy them in `setup`, for example `cp ../../../web/.env . && npm ci`. A checkout is in `.brigade/worktrees/<ticket>/`.
- `publish` can run again after a restart. It must do no harm if everything is published already.
- A change counts from the next start of a ticket.

## Rules

`.brigade/RULES.md` is for everything that each agent must know. Each session reads it at its start. Write facts and limits, in normal sentences:

```markdown
- The test database is shared. Run its tests with `brigade lock database -- npm run test:db`.
- Before a change on the live server, make a backup of its data and try to restore it.
- Texts for users are in English and Spanish.
- After a web feature, add a draft ticket for the same feature in `ios`.
```

`brigade lock <name> -- <command>` is for things that only one agent can use at a time: a test database, a port, a simulator, a server. The others wait. You choose the name.

A rule is only text, so an agent can forget it. What must always be true belongs into `check`.

Commit `settings.yml` and `RULES.md` with your project if you want. Brigade writes a `.gitignore` for the other files.

## Commands

You, `main` and your scripts use the same commands:

| Command | Result |
| --- | --- |
| `brigade` | Opens the queue |
| `brigade up` | Starts the queue without showing it, for example after the start of a server |
| `brigade init` | Writes the files, and starts nothing |
| `brigade add "..."` | A new ticket. The first line is its title. `-` reads it from standard input. Options: `--in <folder>`, `--after 3,4`, `--first`, `--draft`, `--no-checkout`, `--model` |
| `brigade list` | Everything in the queue, as text. `--all` shows all results |
| `brigade show 14` | One ticket, with its checkout and its credits |
| `brigade answer 14 "..."` | Answers a question. Without a text, it accepts the recommendation |
| `brigade tell 14 "..."` | Says something to the agent of a ticket, also while it works |
| `brigade ready 14` | Starts a draft, or continues a ticket after `hold` |
| `brigade hold 14` | Stops a ticket for now. Its work stays |
| `brigade drop 14` | Takes a ticket out. Its commits stay on their branch |
| `brigade stop` | Closes everything. Open tickets continue at the next start |
| `brigade log` | What happened, with the time. `-n 100` shows more |

The agents have four more: `brigade done`, `brigade ask`, `brigade wait` and `brigade lock`. `brigade <command> --help` explains each one.

## What it costs

Each session uses the AI credits (AIC) of your Copilot plan. The list shows them for each ticket, and the total of the workspace in its first line. The total contains `main` and everything that is closed.

**Brigade costs more than one session for a short list.** In January 2027 we gave the same eight small wishes for a shop server to one Copilot session and to Brigade 0.6.0, with the automatic model selection and a medium effort. Nobody answered questions. One wish needed a service that was down for 15 minutes, and two wishes came after 4 and 10 minutes. 17 hidden tests checked the result. The rule was set before: Brigade is worth it if more wishes are correct without help, for at most 1.5 times the credits.

| | Runs | AI credits | Result |
| --- | --- | --- | --- |
| One Copilot session | 1 | 39 | 8 of 8 wishes after 17 minutes, 16 of 17 tests |
| Brigade | 1, stopped after 3 minutes | 69 | 5 wishes merged, 1 waiting for the service, 2 not given yet |

So Brigade was not worth it for this list. We stopped because the limit for our tests was reached. 43 of the 69 credits went to one cause. With the automatic selection, Copilot can review the end of a turn with a second model. This model took "the tickets are in the queue" and "this ticket waits" for "not complete", and a strong model started again. Now each text says that this is a good end. We did not measure the full list again. The review is a part of the automatic selection, so it should not happen if you select a `model`.

In a first trial with a small command line tool, `main` wrote six tickets, and we removed two of them to save credits. Brigade finished the other four without help, although a service was down for some minutes and we stopped one session in the middle. This used 138 credits, with stronger models and a high effort.

**Why one agent for each ticket?** Version 0.5 used a team for one task. For six connected parts of a shop server, about 1,400 lines, one session needed 54 to 61 credits and 4 to 5 minutes (3 runs). A team of three developers and QA needed 549 credits and 17 minutes (1 run). All results passed all 112 hidden tests.

We have no measurement yet for long lists, large tasks in steps, or work over several days.

To keep the cost low:

- Let small wishes be one ticket. `main` does this by itself.
- Use `brigade add` for a clear wish. Then `main` costs nothing.
- Set a `model` or a lower effort in `args` for simple work.
- Start a new conversation in `main` from time to time: answer "no" when `brigade` asks if you want to continue. The tickets keep everything that is important.

## Use it on a server

The queue continues after you close your terminal. So a virtual machine or a server is a good place for it: your laptop can sleep, you can answer a question from your phone, and the agents cannot reach the files on your laptop.

```sh
ssh -t my-server 'cd work && bash -lc brigade'
```

To continue after a restart of the server, run `brigade up` at its start, for example with cron:

```text
@reboot cd $HOME/work && bash -lc 'brigade up'
```

A notification then comes through your own terminal. This works in terminals that know the sequence OSC 9, for example iTerm2, Ghostty and WezTerm, while you are connected.

## Change from version 0.5

Version 0.5 was a different tool: it had a team with roles, and the agents sent messages to each other. Now each ticket has one agent, and the program does the work of the team leader that needs no judgment.

Finish the work of the old team, close it with `brigade stop --all`, and update. The next `brigade` moves `TEAM.md`, the agents and the messages to `.brigade/old`. Your tickets stay. Those that were not complete become drafts, so nothing starts alone. Copy the rules that are still true to `RULES.md`. The old version is still available: [v0.5.0](https://github.com/alejo-valencia/brigade/tree/v0.5.0).

## Requirements and limits

- macOS 11 or newer, or Linux, with Git, tmux 3.4 or newer, and the GitHub Copilot CLI. Sign in with `copilot login`.
- Tested with Copilot CLI 1.0.129 and tmux 3.4, 3.5a and 3.8.
- The agents work with `--allow-all`. Brigade also answers the question "Do you trust the files in this folder?" for them. You answer it one time for `main`.
- Copilot's command sandbox must be off, which is its default. With the sandbox, agents cannot use Brigade.
- Nobody reads the changes before the merge. If a change needs your eyes, say it in the ticket or in a rule: then the agent asks you before it finishes.
- A merge goes into the branch that was open in your repository at the start of the ticket. Brigade creates no pull requests. A rule can tell the agents to open one and to work with it.
- A queue works on one computer.

## Work on Brigade

[How Brigade works](architecture.md) explains the parts, the decisions, and what the code expects from Copilot.

```sh
cargo test                                   # a robot plays Copilot in a private tmux server
cargo test --test copilot -- --ignored       # the real Copilot CLI with a local model, no credits
```
