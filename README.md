<h1 align="center">
  <picture>
    <source media="(max-width: 640px)" srcset="docs/assets/brigade-portrait.svg">
    <img src="docs/assets/brigade-cover.svg" alt="Brigade — Work in parallel. Merge by approval.">
  </picture>
</h1>

<p align="center"><strong>The Rust control plane for parallel, multi-harness coding teams.</strong></p>

<p align="center">
  <a href="Cargo.toml"><img alt="Developer preview: v0.1.0" src="https://img.shields.io/badge/preview-v0.1.0-C4532E?style=flat-square&amp;labelColor=253044"></a>
  <a href="rust-toolchain.toml"><img alt="Toolchain: stable Rust" src="https://img.shields.io/badge/Rust-stable-506477?style=flat-square&amp;logo=rust&amp;logoColor=white&amp;labelColor=253044"></a>
</p>

Give Brigade a folder of Git repositories and a goal. The **Master Agent** proposes tasks. You decide which workers to start, watch them in one terminal, and step into any live session without stopping the others.

Suppose a web feature needs an iOS counterpart. A web worker saying *“done”* is not enough to start the handoff. You review its commit and approve the full SHA. Brigade tests that SHA in a separate checkout. Only after the local merge does the configured rule queue an iOS plan. **Brigade never pushes your changes.**

## Try the offline demo

You need Git, stable Rust, and a native C compiler. You do **not** need an AI account. The demo creates two real repositories and runs scripted workers through the same terminals, MCP bridge, and merge gate as the live drivers.

```sh
git clone https://github.com/alejo-valencia/brigade.git
cd brigade
cargo install --locked --path crates/brigade
brigade demo ../brigade-playground
cd ../brigade-playground
brigade ui
```

| In the terminal board | What to try |
| --- | --- |
| <kbd>a</kbd> | Give the master a goal: `Keep web and iOS in sync`. The demo creates a task for each developer. |
| <kbd>s</kbd> | Start the selected task. Start the other one too; each gets its own Git worktree. |
| <kbd>Enter</kbd> | Take the selected worker’s keyboard. Type `finish` to commit `demo.txt` and submit it for review. |
| <kbd>Ctrl</kbd> + <kbd>]</kbd> | Detach and leave the worker running. Back on the board, <kbd>c</kbd> cancels the selected task and keeps its worktree. |

Press <kbd>q</kbd> to leave the board. Use `brigade status --json` to find the web task ID and its submitted SHA. Inspect the diff under `.brigade/worktrees/web/t-<id>/`, then run `brigade merge <id> --commit <full-sha>`. `brigade events <id>` shows the audit trail. `brigade down` stops the idle host.

## Run on your repositories

Open the **parent folder** of your clones; it need not be a Git repository. Install and sign in to the harnesses you want to use. The wizard lets you select repositories and shared Markdown files before it creates `.brigade/`.

```sh
brigade init
brigade up
brigade config show
brigade config gate web -- cargo test --locked
brigade config set /agents/ios-dev/driver claude
brigade ask "Plan passkey login for web and iOS"
brigade ui
```

Replace `web`, `ios-dev`, and the example test command with those for your workspace. Without a test gate, Brigade refuses to merge. `init` uses no model credits; `ask` starts your configured harness and can incur charges.

**Preview scope:** One local Rust executable hosts the CLI, board, and daemon. Native drivers launch GitHub Copilot CLI and Claude Code; YAML configuration can describe other interactive CLIs. Use trusted repositories and test commands: a worktree is not a sandbox, and agents run as your OS user. The [architecture notes](docs/architecture.md#verification) distinguish offline checks from live provider conformance.

| Read next | What you’ll find |
| --- | --- |
| [Workspace guide](docs/workspace.md) | Configure teams, model routes, knowledge, and cross-repo triggers. |
| [Architecture and trust boundary](docs/architecture.md) | See what the daemon enforces, what cancellation stops, and what it cannot isolate. |
| [Brigade portrait](docs/assets/brigade-portrait.svg) | View the full-size illustration of the web-to-iOS handoff. |
