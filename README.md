# Brigade

<p align="center">
  <picture>
    <source media="(max-width: 640px)" srcset="docs/assets/brigade-portrait.svg">
    <img src="docs/assets/brigade-cover.svg" alt="Brigade — Work in parallel. Stay in control.">
  </picture>
</p>

# The Rust control plane for parallel, multi-harness coding teams.

<p align="left">
  <a href="https://github.com/alejo-valencia/brigade/actions/workflows/ci.yml"><img alt="CI status on main" src="https://img.shields.io/github/actions/workflow/status/alejo-valencia/brigade/ci.yml?branch=main&amp;style=flat-square&amp;label=CI&amp;labelColor=253044"></a>
  <a href="Cargo.toml"><img alt="Developer preview: v0.1.0" src="https://img.shields.io/badge/preview-v0.1.0-C4532E?style=flat-square&amp;labelColor=253044"></a>
  <a href="rust-toolchain.toml"><img alt="Toolchain: stable Rust" src="https://img.shields.io/badge/Rust-stable-506477?style=flat-square&amp;logo=rust&amp;logoColor=white&amp;labelColor=253044"></a>
</p>

Open a folder of Git repositories, give the **Master Agent** a goal, and watch your team work from one terminal. Each worker gets an independent Git checkout with no remote. Step into a session to steer it, then detach while it keeps running.

**Supported today: macOS with GitHub Copilot CLI.** Linux, Windows and Claude Code are not supported yet.

**Use trusted repositories and harnesses.** This preview runs agents as your OS user. Separate Git stores are not an OS sandbox.

**You define the workflow.** Choose the agents, their harnesses, and which tasks to start. Repositories stay independent unless you configure a rule that connects them.

## Get started

**1. Install the CLI.** You need a Mac with Git, stable Rust, and the Xcode command line tools. Install [GitHub Copilot CLI](https://docs.github.com/en/copilot/concepts/agents/about-copilot-cli) and sign in.

```sh
git clone https://github.com/alejo-valencia/brigade.git
cd brigade
cargo install --locked --path crates/brigade
```

**2. Open your workspace.** In a terminal, change to the folder that contains the repositories you want to work on. The folder itself does not need to be a Git repository. Run:

```sh
brigade init
brigade doctor
brigade ui
```

The wizard lets you choose repositories, a harness, and shared Markdown files. It writes `.brigade/` only after you approve the plan. The board starts the local host for you.

For cost-aware model selection, supply an approved catalog with `brigade init --model-catalog models.yaml`. Run `brigade route <task>` to compare candidates without spending credits. See [adaptive model selection](docs/workspace.md#adaptive-model-selection) for setup and examples.

**3. Give your team a goal.** Press <kbd>a</kbd> to ask the Master Agent for a plan. Select a queued task and press <kbd>s</kbd> to start it. Press <kbd>Enter</kbd> to step into a live worker, or <kbd>Ctrl</kbd> + <kbd>]</kbd> to detach. Setup uses no model credits; live sessions use your provider account.

**4. Approve what is ready.** Set the test command of each repository with `brigade config gate <repo> -- <command>`. Brigade then tests every submission, gives it to QA before the merge, and returns rejected work to the developer. `brigade status` lists what needs you. Read a change with `brigade review <id> --diff` and approve it with `brigade merge <id> --commit <sha> --review <review-id>`. Brigade merges locally and never pushes. See [how a change reaches your branch](docs/workspace.md#how-a-change-reaches-your-branch).

[Workspace guide](docs/workspace.md) · [Architecture and trust limits](docs/architecture.md) · [Brand portrait](docs/assets/brigade-portrait.svg)

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
