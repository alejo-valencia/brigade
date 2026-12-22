# Workspace guide

The parent folder does not need to be a Git repository. `brigade init` looks
up to four directory levels down and stops at each checkout. It skips hidden,
dependency, and build directories and does not follow directory symlinks. It
uses the currently checked-out local branches. A repository needs a first
commit before a task can start. Init will not overwrite an existing `.brigade`.

The wizard proposes a workspace master and a PM, developer, and QA agent for
each selected repo. It does not infer relationships between repositories.
`init --driver demo|copilot|claude --yes` accepts the setup defaults,
including root Markdown files and `docs/`, without prompts.

```text
workspace/
  alpha/                    existing checkout
  beta/                     independent checkout
  docs/                     shared project documents
  .brigade/                 separate Git repository
    workspace.yaml          repos, agents, contacts, routes, limits and triggers
    knowledge/              reviewed Markdown
    state.db                local SQLite state and search index (not in Git)
    worktrees/alpha/t-3/    independent task checkout, with its own .git/
    worktrees/.snapshots/   object packs for pending tasks; no Git config or refs
    run/                    local run credentials and temporary uploads (not in config Git)
```

Keep the workspace in a private directory on a local filesystem. Init does not
add a remote. If the root is itself a checkout, it adds `/.brigade/` to that
checkout's local `info/exclude`.

## Configure and operate

```sh
brigade config show
brigade config set /max_runs 3
brigade config set /max_minutes 20
brigade config set /routing/claude/deep/model opus
brigade config gate alpha -- cargo test --locked
brigade config apply ./reviewed-workspace.yaml
brigade add alpha-dev "Improve error messages" --scope src --profile balanced
brigade start 1
brigade attach alpha-dev
brigade cancel 1 --reason "The requirements changed"
```

`config show` emits YAML. `config set` updates an existing JSON pointer with
a YAML value. `config apply` validates a complete configuration, including new
agents, contacts, triggers or drivers. `config gate` takes an executable and
literal arguments, not a shell program. Use the executable for the local OS
(for example `npm.cmd` where required). Configuration changes are Git commits.
Stop live sessions and gates before changing configuration.

A task scope is a repository-relative file or directory, **not a glob**.
`.` means the repository except for protected paths. `.git`, `.brigade`,
`.github`, `.claude`, `.gitmodules`, and `.gitattributes` are protected.
The merge check examines both names of a rename and every commit in the
linear task history. A moved target branch, a dirty target checkout, an empty
change, or a failed gate prevents a merge. Kept worktrees and branches
remain available for inspection; Brigade never force-cleans agent work.

## Review and merge

1. Set the repository's test gate, then run `brigade review <task> --diff` on a
   submitted task. The result names the repository, target branch, base SHA,
   submitted SHA (`commit`), scope, executable and exact test arguments (`gate`).
2. Read the **submitted patch**, not the live worker checkout. The daemon
   renders it in a fresh repository, without pagers or external diff tools,
   and escapes terminal controls. Omit `--diff` for the summary, or use
   `--diff --json` for a script. If the raw patch exceeds 512 KiB, split
   the change for a full preview. An unsuccessful review issues no new ID.
3. If the change and command are correct, run
   `brigade merge <task> --commit <commit> --review <review-id>`. Use the
   response's `review` field for `<review-id>`. The ID is not a credential:
   only an authenticated operator can merge. The commit alone is not approval.

The most recent review is valid for one gate attempt in this host session.
After a failed gate or a host restart, review again. Changing the gate
invalidates the old review even if you change it back. Moving the target
branch or changing the target's Git settings or `info/attributes` after task
start requires a new task; do not delete the old worker's files. A successful
cancel is final. After the task enters `publishing`, it is too late to cancel;
Brigade reports that rather than acknowledging a cancel it cannot honor.
If a different branch is checked out when the gate finishes, switch back to
the target and review the same submission again. Brigade will not overwrite
ignored local files or publish bytes that differ from what the gate tested.
If an untracked or ignored file conflicts, move it to a safe location and
review the same submitted commit again. Sparse checkouts and targets with
skip-worktree index entries are not eligible.
`brigade events <task>` shows issued reviews, invalidations, gate
attempts and results.

Keep `.brigade/worktrees/.snapshots/t-<id>/` and `state.db` while a task is
pending review. The directory contains pack data, **not** a Git repository. A
submission made by an older host with linked worktrees has no independent
snapshot and cannot use the new gate. Inspect the retained work, then create
a new task. Brigade does not auto-import legacy worktrees or old approvals.

## Routes, teams and drivers

The shipped routing profiles are `fast`, `balanced`, and `deep`. Planning
defaults to deep, development to balanced, and QA to fast. Planners can
request a profile for a task. The operator controls the actual model, effort,
and context settings for each harness. Copilot's initial routes use its
`auto` model selection; Claude's use native model aliases. These are editable
profiles, not a live pricing or capabilities database. Unsupported provider
options can fail at launch. The wall-time limit is not a credit or dollar cap.

Each named agent has a role, team, repository, driver, and contact list.
Planners can propose tasks only for approved contacts. A PM can assign only
its own team's developers and QA. Tasks appear on the board for a human to
start. No task starts just because a model reported success.

Cross-repository handoffs are opt-in. A fresh workspace has `on_merge: {}`.
To connect teams, add a named entry with `repo` (the source repository ID)
and `planner` (a PM in another repository) to `on_merge`. A successful merge
then queues a planning task linked to the original task and SHA. Use
`brigade config apply` to apply your configuration, or
`brigade config set /on_merge '{}'` to clear the rules in an existing workspace.

To add another interactive CLI, add a named `harnesses` entry and corresponding
`routing` profiles to the configuration, then select that driver on an agent.
For example, the following is a **fragment**, not a standalone workspace:

```yaml
harnesses:
  local-helper:
    program: my-interactive-agent
    args: ["--model", "{model}", "--mcp-config", "{mcp}", "{brief}"]
routing:
  local-helper:
    fast: {model: small}
    balanced: {model: standard}
    deep: {model: large}
```

`{brief}`, `{mcp}`, `{model}`, `{effort}`, and `{context}` replace whole
arguments. No shell evaluates them. A custom driver must accept the specified
arguments and start Brigade's MCP bridge inside its managed session. GitHub
Copilot CLI and Claude Code have native Rust command builders; their normal
approval UI remains active. Built-in drivers do not request unrestricted tool
access.

## Knowledge and messages

Agents use the stdio Model Context Protocol (MCP) interface to read their
brief and contacts, propose tasks, send messages, read their inbox, submit
work, or request an allowed cancellation. Messages are data. They grant no
permissions and Brigade does not type them into a busy terminal.

`knowledge_search` searches reviewed facts and selected Markdown files (up to
256 KiB per file). `knowledge_propose` creates a pending entry; it does not
change the search results. Use `brigade knowledge proposals` to read the text,
then `brigade knowledge accept <id>` to commit it and rebuild the index.
`brigade knowledge search "decisions"` and `brigade reindex` are available from
the CLI. Do not select secrets or private documents you do not want to give
to an external model.
