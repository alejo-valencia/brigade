<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/header-dark.svg">
    <img src="docs/assets/header-light.svg" width="272" alt="Brigade">
  </picture>
</p>

<h3 align="center">Give it a task. It builds the team.</h3>

<p align="center">
  Brigade runs a team of GitHub Copilot agents side by side in your terminal.
  It recommends who should do the work, asks you, and leads the team.
  You see each agent, and you can talk to it at any time.
</p>

<p align="center">
  <a href="#install"><b>Install</b></a> ·
  <a href="#how-it-works"><b>How it works</b></a> ·
  <a href="#when-to-use-it"><b>When to use it</b></a> ·
  <a href="docs/guide.md"><b>Guide</b></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/screen.png">
    <source media="(max-width: 640px)" srcset="docs/assets/demo-phone.gif">
    <img src="docs/assets/demo.gif" alt="A recording of Brigade. A person asks for a login and a stock page. Brigade recommends a team and asks about the roles and the developers. Two developers work at the same time and send messages. Then QA and a reviewer check the work, and Brigade merges it and reports the result.">
  </picture>
</p>

<p align="center">
  <sub>A real session, shortened from 4 minutes: two features, two developers, QA and a reviewer, 66 AI credits.</sub>
</p>

## Install

```sh
brew install alejo-valencia/tap/brigade
```

This works on a Mac and on Linux with [Homebrew](https://brew.sh). [No Homebrew?](docs/guide.md#install-without-homebrew) You also need the [GitHub Copilot CLI](https://docs.github.com/en/copilot/concepts/agents/about-copilot-cli): sign in one time with `copilot login`.

Then start it in your project, and write what you want in your own words:

```sh
cd my-project
brigade
```

> [!WARNING]
> The agents work **without asking for permission**. They can do everything that you can do on this computer, and a rule is only text. Use Brigade with repositories that you trust, or give it [its own virtual machine](docs/guide.md#use-a-team-on-a-server).

## How it works

1. **You write the task.** One sentence is enough, and it can contain several things.
2. **Brigade recommends a team, and you decide.** Which roles, how many developers, which branches. A small task gets one developer. A risky task gets a planner, QA or a reviewer.
3. **The agents do the work.** Each developer has its own branch and its own folder, so several agents can work at the same time, and nobody overwrites the files of another one. They send messages to each other.
4. **You get one result.** It says what changed, who checked it, and what nobody checked.

<p align="center">
  <img src="docs/assets/ask.png" width="452" alt="Brigade asks about the team. Developer, QA and reviewer are selected. The planner is not selected.">&nbsp;&nbsp;
  <img src="docs/assets/team.png" width="338" alt="The list of the team. Two developers work on two tickets. Each agent shows its work and its AI credits, and below are the last messages.">
</p>

## Why Brigade

- **No agent is hidden.** Each one is a normal Copilot session in its own tmux window. Open it, read it, type in it, or stop it.
- **You make the important decisions.** Brigade asks about the team and about what is not clear. It does not ask about each command, and it starts tiny changes immediately.
- **The rules are yours.** They are Markdown files in your project. Read them, change them, and commit them.
- **You see the cost.** The list always shows the AI credits of the team and of each agent.
- **The team continues without you.** Close the terminal and come back later. On a server, your laptop can sleep, and you can open the team from your phone.
- **It is small.** One program with about 3,000 lines of Rust. No background service, no database, no extra account.

## Make it yours

Brigade creates a folder with the name `.brigade`. `TEAM.md` has the rules for everybody, in plain sentences:

```markdown
- A reviewer reads each change of the payment code. Do not ask me about this.
- After a web feature merges, build the same feature for iOS.
- Do not push, unless I asked for it.
```

Each agent is one file. To add an agent, add a file, or ask Brigade to write it:

```markdown
---
does: Builds and corrects the iOS app
folder: ios
worktree: true
model: gpt-6.2-sol
---
Use SwiftUI. Run the tests with `swift test`.
```

The [guide](docs/guide.md) explains all settings, tickets, commands and keys.

## When to use it

**Start with one Copilot session.** Today's models do a lot of work alone, and a team costs more. We measured it. All results passed the same hidden tests:

| Task | One Copilot session | Brigade team |
| --- | --- | --- |
| Small: one feature for a website and an iOS library | 8 to 12 AI credits, 1 to 2 minutes (3 runs) | 26 to 28 AI credits, 3 to 4 minutes (3 runs) |
| Larger: six connected parts of a shop server, about 1,400 lines | 54 to 61 AI credits, 4 to 5 minutes (3 runs) | 549 AI credits, 17 minutes (1 run) |

So a team does not make one task of this size faster, cheaper or better. Use Brigade for other reasons:

- **You have a list of work, and not one task.** You give tasks at any time, and you see the state of each one.
- **You want to see and steer each agent,** and not only the final result.
- **You want a second agent to check risky changes,** or one change has consequences for other repositories.
- **The work must continue without you,** for example on a server.

[More about the numbers, and how to keep the cost low](docs/guide.md#what-a-team-costs)

## Questions

**Why not subagents?** Subagents are good for short side jobs inside one session. Use Brigade if you want to see and steer each agent: each one has its own terminal, its own model and its own branch.

**Which agents can I use?** Only the GitHub Copilot CLI now. Each agent can use a different model.

**What does it cost?** Brigade is free and open source. Each agent uses the AI credits of your Copilot plan.

**How do I leave and come back?** Press <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>d</kbd>. The team continues. Run `brigade` again to come back.

## Help and development

Brigade is young, and it changes quickly. If something does not work, [open an issue](https://github.com/alejo-valencia/brigade/issues).

[Guide](docs/guide.md) · [How Brigade is built](docs/architecture.md) · [CI](https://github.com/alejo-valencia/brigade/actions/workflows/ci.yml) · License: [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option
