# Brigade

<p align="center">
  <picture>
    <source media="(max-width: 640px)" srcset="docs/assets/brigade-portrait.svg">
    <img src="docs/assets/brigade-cover.svg" alt="Brigade. Work in parallel. Stay in control.">
  </picture>
</p>

**A team of Copilot sessions in tmux that follows your written rules.**

<p align="left">
  <a href="https://github.com/alejo-valencia/brigade/actions/workflows/ci.yml"><img alt="CI status on main" src="https://img.shields.io/github/actions/workflow/status/alejo-valencia/brigade/ci.yml?branch=main&amp;style=flat-square&amp;label=CI&amp;labelColor=253044"></a>
</p>

You talk with Brigade, the main agent. For each new task, it recommends a team and asks you: which roles, how many developers, which branches. Then it starts the other agents, reads their reports, and tells you the result. Each agent is a normal Copilot session in its own tmux window. You can watch it and type in it at any time.

Brigade is small on purpose. It opens the terminals and carries the messages. Everything else is a rule in a text file: who checks a change, when it merges, and what it means for your other repositories. The agents decide how to follow the rules.

> [!WARNING]
> The agents can do everything on this computer that you can do, **without a question**. A rule is only text, so an agent can forget it or misunderstand it. Use Brigade only with repositories that you trust.

## Start

You need a Mac or a Linux computer with Git, Rust, tmux 3.4 or newer, and the [GitHub Copilot CLI](https://docs.github.com/en/copilot/concepts/agents/about-copilot-cli). Sign in with `copilot login`.

```sh
brew install tmux       # on Debian and Ubuntu: sudo apt install tmux
cargo install --locked --git https://github.com/alejo-valencia/brigade
```

To update Brigade, run the second command again.

Go to the folder that contains your repositories, or to one repository. Then run:

```sh
brigade
```

The first time, Brigade asks you and then creates the team files. After that, it opens tmux with the main agent, and beside it the list of all agents and tickets:

<p align="center">
  <img src="docs/assets/screen.png" width="900" alt="Brigade in a terminal. A strip at the top shows the brand, the team and one tab for each agent. The main agent is on the left. The list on the right shows the agents with their work and credits, the total credits of the team, four tickets with colored states, and the last messages.">
</p>

Write your goal to the main agent. The list always shows the full team, and you do not need to scroll: in a small window, it shows less text.

| To | Do this |
| --- | --- |
| Open an agent | Click it in the list or in the strip at the top, or press <kbd>ctrl</kbd>+<kbd>b</kbd> and then its number |
| Read a ticket | Click it. <kbd>esc</kbd> closes it |
| Use the list with the keyboard | <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>→</kbd>. The arrows select, <kbd>enter</kbd> opens, <kbd>esc</kbd> goes back to the main agent |
| Leave | <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>d</kbd>. The team continues, and `brigade` brings you back |

A green point in the strip shows an agent that works. A yellow note says how many tickets wait for you, in each window. On a narrow terminal, for example a phone, the list has its own tab with the name `team`.

## Agree the team for each task

Each task needs a different team. A small page needs one developer. A new sign-in can need a planner, two developers and a reviewer. So Brigade looks at the task first, and then asks you in a form:

```text
I recommend one developer and a separate check. A date error could put an order in the wrong month.

 Roles:
 ❯ ✓ Developer: builds the export
   • Planner: not necessary for this size
   ✓ QA: checks the file and the first and last day of a month
   • Reviewer: no risk for security or stored data
```

It can also ask about the number of developers, the branches, and what is not clear in your request. Its recommendation is selected already, so <kbd>enter</kbd> accepts it. If you leave out a check, it tells you in the result that nobody else checked the work. If a role has no file yet, Brigade writes it.

It does not ask about a tiny change, or if you name the team yourself: *"Use two developers and no QA."*

While a form is open, the messages of the other agents wait, and the list shows `asks you`. If a message waits and nobody pressed a key for five minutes, the form closes. Brigade keeps the questions for you and continues with the other work.

A rule in `TEAM.md` is stronger. For example: *"A QA agent checks each change. Do not ask about the team."*

## Write your rules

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

## Describe your agents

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

**Keep the cost low.** A new session sends 25,000 to 40,000 tokens before its first step, so the model matters for small steps too. When the context window of a session is full, Copilot removes old parts and saves the conversation again, which costs much more than a normal step. For a large review, `--context long_context` can be cheaper if your model has the same price for both windows. `/model` in Copilot shows the prices.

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
- `pm` adds the plan. A developer builds it. `qa` checks it. Each of them changes `state` and `agent`.
- At most two tickets are in work at the same time.
```

If you want no forms, add `--no-ask-user` to the `args` of `main`. Then it asks in normal text.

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

Brigade does not block anything: no required checks, no limits for files, and no credit limit. Every session uses your Copilot plan.

**The list shows what the team costs.** The total is in the line `Agents`, in AI credits (AIC). It contains all sessions since the first day of the team, also those that are closed. Below it, each agent has its own total. `brigade list` shows the same numbers, and the credits of each open session. There are no numbers for tickets, because one session can work on several tickets.

## Use a team on a server

The team continues after you close your terminal. So a virtual machine or a server is a good place for it: your laptop can sleep, you can also open the team from your phone, and the agents cannot reach the files on your laptop.

```sh
ssh -t my-server 'cd work && bash -lc brigade'
```

A message for you then becomes a notification of your own terminal. This works in terminals that know the sequence OSC 9, for example iTerm2, Ghostty and WezTerm.

## When a team is useful

A team costs more than one agent. We gave the same small feature for a website and an iOS library to both, three times each, with Copilot's automatic model selection. All results passed the same hidden tests:

| | AI credits | Time |
| --- | --- | --- |
| One normal Copilot session | 8 to 12 | 1 to 2 minutes |
| A Brigade team with a developer and a QA agent for each repository | 26 to 28 | 3 to 4 minutes |

The cost depends on the models. In three earlier trials, Copilot selected stronger models for some agents, and the team needed 55 to 90 AI credits for the same feature.

Use one agent for small work. Use a team if the work is large, if parts of it can run at the same time, if you want another agent to check each change, or if one change has consequences for other repositories.

## Good to know

- Supported now: macOS and Linux with the GitHub Copilot CLI. Tested with Copilot CLI 1.0.129 and tmux 3.4, 3.5a and 3.8.
- Brigade answers Copilot's question "Do you trust the files in this folder?" for the agents that it starts. You answer it for the main agent.
- Copilot's command sandbox must be off, which is its default. With the sandbox, agents cannot use Brigade. Then they see `Operation not permitted`.
- An earlier version enforced tests, QA, scopes and credit limits in code. It is still available as the tag [`strict-version`](https://github.com/alejo-valencia/brigade/tree/strict-version).

## Work on Brigade

[How Brigade works](docs/architecture.md) explains the parts, the decisions, and what the code expects from Copilot.

```sh
cargo test                                   # a robot plays Copilot in a private tmux server
cargo test --test copilot -- --ignored       # the real Copilot CLI with a local model, no credits
```

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
