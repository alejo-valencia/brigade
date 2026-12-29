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

You talk with one main agent. It plans the work, starts the other agents, reads their reports, and tells you the result. Each agent is a normal Copilot session in its own tmux window. You can watch it and type in it at any time.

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

The first time, Brigade asks you and then creates the team files. After that, it opens tmux with the main agent and the list of agents:

```text
 ❯ Add discounts to the website.                      │ 0 main     open, 9.8 AIC
                                                      │   Talks with the user, plans the work
 The website change is in progress.                   │   and leads the team
                                                      │
 ❯ Message from web-dev:                              │ 1 web-dev  idle 2m, 14.2 AIC
   Done: branch brigade/web-dev.1, commit 3f1c2ab.    │   Add child fares and group discounts
   All 9 tests pass.                                  │   branch brigade/web-dev.1
                                                      │
 web-dev is finished. web-qa checks the change now.   │ 2 web-qa   working 40s, 3.1 AIC
                                                      │   Check brigade/web-dev.1
                                                      │   branch brigade/web-qa.1
──────────────────────────────────────────────────────│
❯                                                     │ ctrl+b 0-9, or a click below
──────────────────────────────────────────────────────│ ctrl+b d: leave, the team continues
```

Write your goal to the main agent. To open an agent, click its name in the bottom line, or press <kbd>ctrl</kbd>+<kbd>b</kbd> and then its number. Press <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>d</kbd> to leave. The team continues, and `brigade` brings you back.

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
- A QA agent checks each code change before the merge. Text changes do not need this.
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

The list beside the main agent shows all tickets that are not `done` or `dropped`. The states are your choice. Brigade does not write these files, so describe your way of working in `TEAM.md`. For example:

```markdown
- `main` writes a ticket for each request, with the exact words of the user, and tells the user its number.
- `pm` adds the plan. A developer builds it. `qa` checks it. Each of them changes `state` and `agent`.
- At most two tickets are in work at the same time.
```

If several tickets are in work, add `--no-ask-user` to the `args` of `main`. A question form holds the messages of the other agents until you answer it.

## Commands

You and the agents use the same commands.

| Command | Result |
| --- | --- |
| `brigade` | Opens the team |
| `brigade init` | Creates the team files, and starts nothing |
| `brigade list` | Shows each agent, what it does, its work now, and the open tickets |
| `brigade start web-dev "..."` | Opens a window for an agent and gives it work |
| `brigade send web-dev "..."` | Sends a message. `brigade send user "..."` shows you a notification |
| `brigade read web-dev` | Shows the screen of an agent |
| `brigade stop web-dev` | Closes an agent. `brigade stop --all` closes the team |
| `brigade log` | Shows the last 20 messages. `-n 50` shows more |

`brigade start` has three options:

- `--model <name>` uses another model for this work.
- `--at <branch or commit>` starts the checkout there. QA uses it to check the exact change in a clean folder.
- `--continue` opens the last conversation and checkout of the agent again.

## What Brigade does for the team

- **It types messages into the terminal of an agent.** A busy agent reads a message during its work. If you type there, the message waits until your input line is free.
- **It tells the team about silence.** If an agent stops and sends no message, the agent that gave it the work gets a note after 20 seconds, with the end of its screen.
- **It keeps the work.** When an agent stops, its commits stay on its branch. Brigade removes a checkout only if it has no uncommitted files, and a branch only if it is merged or has no commits of its own. Files that Git ignores, such as `.env`, go with the checkout.
- **It gives each agent the rules as a part of its session.** They stay there when a long conversation is shortened.

Brigade does not block anything: no required checks, no limits for files, and no credit limit. The list shows the AI credits (AIC) that each open agent used. Every session uses your Copilot plan.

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
