# Guide

The details of Brigade: the screen, the rules, the agents, the tickets, the commands and the cost. To see what Brigade is and to install it, read the [README](../README.md).

- [Install and update](#install-and-update)
- [The screen and the keys](#the-screen-and-the-keys)
- [The team for each task](#the-team-for-each-task)
- [Your rules](#your-rules)
- [Your agents](#your-agents)
- [Tickets](#tickets)
- [Commands](#commands)
- [What Brigade does for the team](#what-brigade-does-for-the-team)
- [What a team costs](#what-a-team-costs)
- [Use a team on a server](#use-a-team-on-a-server)
- [Requirements and limits](#requirements-and-limits)
- [Work on Brigade](#work-on-brigade)

## Install and update

With [Homebrew](https://brew.sh), on a Mac or on Linux. It also installs tmux:

```sh
brew install alejo-valencia/tap/brigade
brew upgrade brigade        # later, for a new version
```

After an update, run `brigade` one time. It replaces the list of an open team and does not interrupt the agents. An agent gets new instructions when it starts the next time.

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

## The screen and the keys

Go to the folder that contains your repositories, or to one repository, and run `brigade`. The first time, it asks you and then creates the team files. After that, it opens tmux with the main agent, and beside it the list of all agents and tickets:

<p align="center">
  <img src="assets/screen.png" alt="Brigade in a terminal. A strip at the top shows the brand, the team and one tab for each agent. The main agent is on the left. The list on the right shows the agents with their work and credits, the total credits of the team, two tickets with colored states, and the last messages.">
</p>

Write your goal to the main agent. The list always shows the full team, and you do not need to scroll: in a small window, it shows less text.

| To | Do this |
| --- | --- |
| Open an agent | Click it in the list or in the strip at the top, or press <kbd>ctrl</kbd>+<kbd>b</kbd> and then its number |
| Read a ticket | Click it. <kbd>esc</kbd> closes it |
| Use the list with the keyboard | <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>→</kbd>. The arrows select, <kbd>enter</kbd> opens, <kbd>esc</kbd> goes back to the main agent |
| Leave | <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>d</kbd>. The team continues, and `brigade` brings you back |

A green point in the strip shows an agent that works. A yellow note says how many tickets wait for you, in each window. On a narrow terminal, for example a phone, the list has its own tab with the name `team`.

## The team for each task

Each task needs a different team. A small page needs one developer. A new sign-in can need a planner, two developers and a reviewer. So Brigade looks at the task first, and then asks you in a form about:

- the roles, for example developer, planner, QA and reviewer
- the number of developers and the branches
- what is not clear in your request

Its recommendation is selected already, so <kbd>enter</kbd> accepts it. If you leave out a check, it tells you in the result that nobody else checked the work. If a role has no file yet, Brigade writes it.

It does not ask about a tiny change, or if you name the team yourself: *"Use two developers and no QA."*

While a form is open, the messages of the other agents wait, and the list shows `asks you`. If a message waits and nobody pressed a key for five minutes, the form closes. Brigade keeps the questions for you and continues with the other work.

A rule in `TEAM.md` is stronger. For example: *"A QA agent checks each change. Do not ask about the team."* If you want no forms, add `--no-ask-user` to the `args` of `main`. Then it asks in normal text.

## Your rules

```text
.brigade/
  TEAM.md            the rules for everybody
  agents/
    main.md          the agent that you talk with
    web-dev.md       one file for each agent
    web-qa.md
```

`TEAM.md` starts with a short set of useful rules. Change all of them. For example:

```markdown
- A reviewer reads each change of the payment code. Do not ask me about this.
- After a web feature merges, build the same feature for iOS.
- Use a cheaper model for simple work.
- Do not push, unless the user asked for it.
```

A change applies to each agent that starts after it. You can also ask the main agent to improve the rules or the team: these files are normal text for it too.

## Your agents

To add an agent, add a file. Its name is the name of the agent. For two pieces of work at the same time, no second file is necessary: `ios-dev-2` is a copy that uses the file of `ios-dev`.

```markdown
---
does: Builds and corrects the iOS app
folder: ios
worktree: true
model: gpt-6.2-sol
args: [--reasoning-effort, high]
---
- Use SwiftUI. Read docs/contract.md before you change a price.
- Run the tests with `swift test`.
```

| Setting | Meaning |
| --- | --- |
| `does` | One line for the list, so that you and the other agents know what this agent is for |
| `folder` | Where it works, from the folder that contains `.brigade` |
| `worktree` | `true` gives each new work its own Git worktree and branch. Then two agents do not overwrite each other's files |
| `model` | A Copilot model. Without it, your Copilot settings decide. A strong default model makes a team expensive |
| `args` | More options for `copilot`, for example `--deny-tool=shell(git push)` |

The text below the settings is for this agent only.

## Tickets

If you give your team more than one piece of work, let the main agent write tickets. A ticket is a file in `.brigade/tickets`, for example `014-balance.md`:

```markdown
---
title: Fix the balance of May
state: building
agent: web-dev-2
---
The words of the user, the plan, and the results.
```

The list beside the main agent shows all tickets that are not `done` or `dropped`. The states are your choice. A state with `you` or `wait`, for example `waiting for you`, is yellow and at the top. Words such as `building`, `checking` and `publishing` have their own colors. Brigade does not write these files, so describe your way of working in `TEAM.md`. For example:

```markdown
- `main` writes a ticket for each request, with the exact words of the user, and tells the user its number.
- The agent that starts a step changes `state` and `agent`.
- At most two tickets are in work at the same time.
```

## Commands

You and the agents use the same commands.

| Command | Result |
| --- | --- |
| `brigade` | Opens the team |
| `brigade init` | Creates the team files, and starts nothing |
| `brigade list` | Shows each agent, what it does, its work now, the open tickets, and the credits of the team |
| `brigade start web-dev "..."` | Opens a window for an agent and gives it work |
| `brigade send web-dev "..."` | Sends a message. `brigade send user "..."` shows you a notification |
| `brigade read web-dev` | Shows the screen of an agent |
| `brigade stop web-dev` | Closes an agent. `brigade stop --all` closes the team |
| `brigade log` | Shows the last 20 messages. `-n 50` shows more |

`brigade send --no-answer` is for a message such as "wait until I confirm". Without this option, the sender gets a note if the agent stops and does not answer.

`brigade start` has three options:

- `--model <name>` uses another model for this work.
- `--at <branch or commit>` starts the checkout there. QA uses it to check the exact change in a clean folder.
- `--continue` opens the last conversation and checkout of the agent again.

## What Brigade does for the team

- **It types messages into the terminal of an agent.** A busy agent reads a message during its work. If you type there, the message waits until your input line is free.
- **It tells the team about silence.** If an agent does not answer its work or a message and does nothing for 20 seconds, the sender gets a note with the end of its screen. So a lost connection does not stay hidden.
- **It keeps the work.** When an agent stops, its commits stay on its branch. Brigade removes a checkout only if it has no uncommitted files, and a branch only if it is merged or has no commits of its own. Files that Git ignores, such as `.env`, go with the checkout.
- **It gives each agent the rules as a part of its session.** They stay there when a long conversation is shortened.

Brigade does not block anything: no required checks, no limits for files, and no credit limit. A rule is only text, so an agent can forget it or misunderstand it.

## What a team costs

Every session uses your Copilot plan. The list shows the total of the team in the line `Agents`, in AI credits (AIC). It contains all sessions since the first day of the team, also those that are closed. Below it, each agent has its own total. `brigade list` shows the same numbers, and the credits of each open session. There are no numbers for tickets, because one session can work on several tickets.

A team costs more than one agent. We measured it two times, with the automatic model selection of Copilot. In both measurements, one session and the team got the same order, and the same hidden tests checked the results.

**A small task:** one feature for a website and an iOS library. All results passed all tests.

| | Runs | AI credits | Time |
| --- | --- | --- | --- |
| One Copilot session | 3 | 8 to 12 | 1 to 2 minutes |
| A team with a developer and a QA agent for each repository | 3 | 26 to 28 | 3 to 4 minutes |

In three earlier trials, Copilot selected stronger models for some agents, and the team needed 55 to 90 AI credits for the same feature.

**A larger task (January 2027, Brigade 0.5.0):** six connected parts of the server of a shop, with a written specification: reservations, invoices, reports, an import command, web pages, and access keys. The result has about 1,400 lines with its tests. All results passed all 112 tests, which nobody had seen.

| | Runs | AI credits | Time |
| --- | --- | --- | --- |
| One Copilot session | 3 | 54 to 61 | 4 to 5 minutes |
| The team that Brigade recommended: three developers and QA | 1 | 549 | 17 minutes |

There is only one run of the team, because it was so expensive. Its numbers can be different in another run: Copilot selected a strong model for one developer, and this model caused 70 % of the cost. But the reasons for the long time do not depend on the model:

- Each developer read the full specification and agreed the interfaces with the others. So each one needed about as many steps as the one session needed for everything.
- QA sent the work back two times. It found one real mistake, which only the team had made, and several extreme cases that no customer has.

We expect that several developers help if each part is a large task by itself, or if the work has long waiting times. We did not measure this.

**To keep the cost low,** use one agent for one task, or name a small team yourself: *"One developer, no QA."* Brigade can recommend more developers than the work needs. Set a `model` for each agent. A new session sends 25,000 to 40,000 tokens before its first step, so the model matters for small steps too. When the context window of a session is full, Copilot removes old parts and saves the conversation again, which costs much more than a normal step. For a large review, `--context long_context` can be cheaper if your model has the same price for both windows. `/model` in Copilot shows the prices.

## Use a team on a server

The team continues after you close your terminal. So a virtual machine or a server is a good place for it: your laptop can sleep, you can also open the team from your phone, and the agents cannot reach the files on your laptop.

```sh
ssh -t my-server 'cd work && bash -lc brigade'
```

A message for you then becomes a notification of your own terminal. This works in terminals that know the sequence OSC 9, for example iTerm2, Ghostty and WezTerm.

## Requirements and limits

- macOS 11 or newer, or Linux, with Git, tmux 3.4 or newer, and the GitHub Copilot CLI. Sign in with `copilot login`.
- Tested with Copilot CLI 1.0.129 and tmux 3.4, 3.5a and 3.8.
- Brigade answers Copilot's question "Do you trust the files in this folder?" for the agents that it starts. You answer it for the main agent.
- Copilot's command sandbox must be off, which is its default. With the sandbox, agents cannot use Brigade. Then they see `Operation not permitted`.
- An earlier version enforced tests, QA, scopes and credit limits in code. It is still available as the tag [`strict-version`](https://github.com/alejo-valencia/brigade/tree/strict-version).

## Work on Brigade

[How Brigade works](architecture.md) explains the parts, the decisions, and what the code expects from Copilot.

```sh
cargo test                                   # a robot plays Copilot in a private tmux server
cargo test --test copilot -- --ignored       # the real Copilot CLI with a local model, no credits
```
