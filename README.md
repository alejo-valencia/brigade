<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/header-dark.svg">
    <img src="docs/assets/header-light.svg" width="272" alt="Brigade">
  </picture>
</p>

<h3 align="center">Write your list. Come back to finished work.</h3>

<p align="center">
  Brigade is a queue for GitHub Copilot in your terminal.
  Each ticket gets its own agent and its own branch, and only tested work is merged.
  If something is blocked, Brigade waits and continues alone.
  You answer only what only you can decide.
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
    <img src="docs/assets/demo.gif" alt="A recording of Brigade. A person wants a login, a page for the staff, and old orders deleted. Brigade writes three tickets. Two agents work at the same time, and one result is complete. The third agent asks before it deletes data. The person accepts its recommendation, and the work continues.">
  </picture>
</p>

<p align="center">
  <sub>The first two minutes of a real session, shortened. This shop has the rule "Ask me before you delete data of customers".</sub>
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
> The agents work **without asking for permission**. They can do everything that you can do on this computer, and nobody reads a change before the merge. Use Brigade with repositories that you trust, or give it [its own virtual machine](docs/guide.md#use-it-on-a-server).

## How it works

1. **You write a list.** One wish or twenty, in any form. Brigade makes tickets from it, and you can leave.
2. **Each ticket gets one agent.** It plans, builds and tests alone, in its own branch and folder. Three tickets run at the same time. A large task becomes steps, and each step gets a fresh agent.
3. **Brigade merges what passes your tests.** It runs them on top of the newest state of your branch. If they fail, the agent gets the output and corrects it.
4. **You answer the questions, when you have time.** All of them are in one place, each with a recommendation. The other tickets continue.

<p align="center">
  <img src="docs/assets/question.png" width="540" alt="The page of a ticket. The agent asks if it may delete old orders, and recommends a backup first. Enter accepts the recommendation.">&nbsp;&nbsp;
  <img src="docs/assets/list.png" width="218" alt="The list. One ticket needs the user, one works, and one is done. Each one shows its AI credits.">
</p>

## Why Brigade

Agents are fast. But work stops when nobody is there: at a question, a lost connection, a rate limit, or a server that is down. Brigade takes care of this time.

- **A blocked ticket continues alone.** The agent says how to see that the server is back. Brigade looks again and again, without AI credits, and then wakes the agent up.
- **A question blocks only its own ticket.** It costs nothing until you answer, and then the agent still knows everything.
- **A crash or a restart does not end the work.** Each open ticket continues, and its files and commits stay.
- **Nothing is merged before your tests pass.** Merges happen one after the other, and your open files are never overwritten.
- **Agents do not disturb each other.** With `brigade lock`, only one of them at a time uses the test database.
- **You see the cost, and you limit it.** Each ticket shows its AI credits. At your limit, Brigade asks you.
- **Nothing is hidden.** Each agent is a normal Copilot session in a tmux window. Open it, read it, or type in it.
- **It is small.** One program with about 4,400 lines of Rust. No background service, no database, no extra account.

## Make it yours

Brigade finds your repositories and your test commands, and writes them into `.brigade/settings.yml`:

```yaml
agents: 3        # tickets at the same time
limit: 200       # AI credits for one ticket, before Brigade asks you

repositories:
  "web":
    setup: npm ci
    check: npm test
    publish: git push
```

`.brigade/RULES.md` is for what each agent must know, in normal sentences:

```markdown
- The test database is shared. Run its tests with `brigade lock database -- npm run test:db`.
- Ask me before you change how customers pay.
```

The [guide](docs/guide.md) explains all settings, commands and keys.

## When to use it

**For one task or a short list, use one Copilot session.** It is cheaper. We measured it with eight small wishes for a shop server. One of them needed a service that was down for 15 minutes, and two came later:

| | Wishes complete | Hidden tests | AI credits | Time |
| --- | --- | --- | --- | --- |
| One Copilot session | 8 of 8 | 16 of 17 | 39 | 17 minutes |
| Brigade, stopped at our limit | 5 of 8 | not comparable | 69 | 3 minutes |

Most of the difference came from one problem: a reviewer in Copilot took "this ticket waits" for "not complete", and started an expensive model. We changed the texts for this, but we did not measure the full list again. [All numbers](docs/guide.md#what-it-costs)

Brigade is made for other work:

- **Your list grows over days,** in one or several repositories, and you want to see the state of everything.
- **You are away,** and the work must not stop at the first question, lost connection or restart.
- **Large tasks** that do not fit into one conversation.
- **A server** where the work continues while your laptop sleeps.

These are the reasons why we built it. We have no measurement for them yet.

## Questions

**Does another agent check the work?** No. In our measurements, more agents for one task made it slower and more expensive, and not better. Your tests decide what is merged. If you want to see a change first, write it in the ticket.

**Why not `/delegate` or the coding agent on GitHub?** They are good if everything that the work needs is on GitHub. Brigade works on your own computer or server, with your tools, your databases and your network.

**Which agents can I use?** Only the GitHub Copilot CLI now. Each ticket can use a different model.

**What does it cost?** Brigade is free and open source. The agents use the AI credits of your Copilot plan.

**How do I leave and come back?** Press <kbd>ctrl</kbd>+<kbd>b</kbd> and then <kbd>d</kbd>. The work continues. Run `brigade` again to come back.

**I used version 0.5 with a team. What now?** This version is different. [Your tickets stay, and the guide shows how to change](docs/guide.md#change-from-version-05).

## Help and development

Brigade is young, and it changes quickly. If something does not work, [open an issue](https://github.com/alejo-valencia/brigade/issues).

[Guide](docs/guide.md) · [How Brigade is built](docs/architecture.md) · [CI](https://github.com/alejo-valencia/brigade/actions/workflows/ci.yml) · License: [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option
