# Workspace guide

The parent folder does not need to be a Git repository. `brigade init` looks
up to four directory levels down and stops at each checkout. It skips hidden,
dependency, and build directories and does not follow directory symlinks. It
uses the currently checked-out local branches. A repository needs a first
commit before a task can start. Init will not overwrite an existing `.brigade`.

The wizard proposes a workspace master and a PM, developer, and QA agent for
each selected repo. It does not infer relationships between repositories.
`init --driver demo|copilot --yes` accepts the setup defaults,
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
brigade doctor
brigade config show
brigade config set /max_runs 3
brigade config set /max_minutes 20
brigade config set /routing/copilot/deep/model <model-id>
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
linear task history. A missing QA pass, a dirty target checkout, an empty
change, or a failed gate prevents a merge. Kept worktrees and branches
remain available for inspection; Brigade never force-cleans agent work.

## How a change reaches your branch

```text
developer submits -> your test command -> QA on that exact commit -> your approval -> merge
                          | fails            | fails
                          +---- correction by the same developer ----+
```

1. **Tests.** Brigade runs the repository's test command on the submitted commit,
   in a clean copy. Failed tests go back to the developer and cost no QA credits.
2. **QA.** Every QA agent of the repository gets a task for that commit. Its
   checkout is the submitted commit, before any merge. QA records `pass`, `fail`
   or `blocked` with evidence. Brigade refuses a pass if QA changed a tracked
   file or ran no command, and it keeps a record of the commands that QA ran.
3. **Correction.** A `fail` creates a correction task for the same developer. It
   continues from the rejected commit and contains the evidence. After two
   corrections Brigade stops and asks you.
4. **Your approval.** `brigade status` lists what needs you. A merge is not
   possible before every QA agent passed that commit.

If another change merges first, Brigade replays the submission on the new
branch head and tests it again. An earlier QA pass stays valid only if the two
changes touched different files. A conflict becomes a correction task, so the
developer keeps both changes.

| Setting | Values |
| --- | --- |
| `repos.<name>.qa` | `before_merge` (default), `after_merge` (see [release readiness](#release-readiness)), `off` |
| `autostart` | `qa_and_fixes` (default in new workspaces): Brigade runs tests, QA and corrections. `all`: it also starts every other task that is ready. `off`: you start each task |

```sh
brigade add web-dev "Show the new field" --scope src --after 12   # wait for task 12
brigade retest 14     # ask QA again, for example after you corrected a test tool
brigade undo 14       # build a change that takes a merged task back
brigade update 14     # replay a submission on the branch head yourself
brigade pause         # stop automatic work; `brigade resume` continues it
```

A task that waits for others starts only after they are merged or finished with
a QA pass. If that work is canceled, the waiting task is canceled too.
`undo` needs the same tests, QA and approval as every other change.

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
invalidates the old review even if you change it back. Changing the target's
Git settings or `info/attributes` after task start requires a new task; do not
delete the old worker's files. A successful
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
defaults to deep. Development and QA default to balanced. A planner must state
the profile of each task it creates, with a reason. The operator controls the actual model, effort,
and context settings for each harness. Copilot's initial routes use its
`auto` model selection. Without a catalog, Copilot chooses its own effort with `auto`; even if an
older workspace specifies an effort, Brigade omits it from the effective
route. Select a supported named Copilot model to set an explicit effort. These are editable
profiles, not a live pricing or capabilities database. Unsupported provider
options can fail at launch. The wall-time limit is not a credit or dollar cap.

### Adaptive model selection

Brigade can choose a **named model before launch** instead of handing `auto` to
the provider. Copy [the catalog example](../examples/model-catalog.yaml) to
`models.yaml`. Replace the example IDs and rates with models enabled for your
account. Copilot's `/model` picker shows its AI-credit rates per million tokens.
`capability` is your assessment of the hardest work each model can do (`fast`,
`balanced`, or `deep`). Declare `long_context` or `efforts` only if supported.
Brigade does not fetch prices, test account entitlements, or send the brief to
a separate model to classify it.

```sh
brigade init --driver copilot --model-catalog models.yaml  # new workspace
brigade up
brigade add ledger-qa "Verify rollback after a database restart" --scope ledger.py
brigade route 1           # use the task ID returned by add; no model starts
brigade start 1           # passes the selected model ID to the harness
brigade route 1           # now shows the recorded decision, not a new estimate
```

For an **existing** idle workspace, use `brigade config catalog copilot models.yaml`.
This replaces only that driver's catalog. Selection applies to that driver's
`auto` profiles; an explicit model remains pinned and is not ranked or subject
to the selector's estimate ceiling. With no catalog, all old routes keep
their behavior. To delegate again, remove the driver's entry from
`model_selection` with `config apply`. A custom harness must use `{model}`.

The comparison works as follows:

1. The planner states the difficulty and the reason. Brigade also looks for
   words that signal risk, such as a crash, a retry, access, money or private
   data. The higher of the two levels applies, so a word can raise the level
   but never lower it. Planning is always `deep`. The words are only a safety
   net: on 24 briefs that were not used to write them, they missed 5 of the
   risky ones.
2. It excludes models below that level, models missing a requested context
   or effort, and estimates above `max_estimated_aic` (optional). It estimates
   **input/output tokens per run** at 12,000/1,000 for fast, 40,000/2,500 for
   balanced, and 100,000/5,000 for deep. It prices input at the uncached rate.
   These are planning estimates, **not a provider spending limit**.
3. Among eligible models it minimizes estimated credits divided by the
   observed pass probability, `(passes + 2) / (passes + failures + 3)`.
   Cold starts favor the lowest estimate. After at least three assessed tasks,
   a pass rate below one third excludes that model. Ties favor higher
   capability, then model ID. If no model qualifies, the task stays queued;
   `brigade route <id>` shows why each candidate was excluded.

History uses up to 64 recent assessed tasks from this workspace with the same
agent, repository, driver, and difficulty. The most recent QA verdict on a
developer's commit decides: `pass` is a success and `fail` is a failure. In a
repository without a QA agent, a merge counts as a success. A failed test gate,
or a run that used Brigade and then stopped without submitting, is a failure.
These are not evidence of model quality: a `blocked` verdict, a start that never
reached Brigade (for example an expired login), a canceled run without a failed
gate, and a provider-selected `auto` model.
Use `brigade feedback <id> pass|fail` to assess a finished named-model run
yourself, or `ignore` to remove it from the history. The last assessment
replaces the earlier one; it does not rewrite prior launch decisions or grant
merge approval.

`config catalog` prints a warning for each profile that is pinned to a named
model, because the catalog does not apply there. An optional `workload_estimates`
entry for a named agent replaces the default token estimate with a comparable
earlier measurement, for example
`backend-qa: {tokens: {input: 90000, output: 2000}, samples: 3, source: "prior QA receipts"}`.
The route receipt keeps the source of the estimate.

### Team assignments and custom drivers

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
arguments and start Brigade's MCP bridge inside its managed session.

### Permissions and the sandbox

Every Copilot run gets its own Copilot home folder. Your personal permission
mode, hooks and MCP servers do not apply to agents. Brigade keeps your
co-author preference for commits and removes the folder when the run ends.

| Role | May do without a question | Never |
| --- | --- | --- |
| master, pm | Brigade tools | Shell commands, file changes |
| developer | Shell commands, edits inside the task scope | `git push`, any `gh` command |
| qa | Shell commands, own test files in `$TMPDIR` | Edits in the checkout, `git push`, any `gh` command |

Shell commands of developers and QA run in the **macOS sandbox**. They can use
the checkout, temporary files, the internet, local ports, and the usual tool
folders and caches (Xcode, Homebrew, Cargo, npm, Gradle and others). They cannot
read your other files, your keys, your GitHub sign-in, the workspace settings or
your own copies of the repositories. The sandbox can read package registry
settings such as `~/.npmrc`, because builds need them. SwiftPM starts its own
sandbox, so agents must use `swift build --disable-sandbox`.

Change the rules for a role or for one agent with `config apply` or `config set`:

```yaml
permissions:
  developer:
    deny: ["shell(npm publish)"]     # added to the built-in list
    paths: ["~/Library/Android/sdk"] # more folders to use
  web-qa:
    allow: ["shell(npm test:*)"]     # replaces the built-in list
  ios-dev:
    sandbox: false                   # only if a tool cannot run in the sandbox
```

The rules use Copilot's own syntax (`copilot help permissions`). Without the
sandbox, Copilot asks before a command uses a path or a web address that is not
open. The board then shows that the agent needs you: attach, answer, and detach.

These checks stop mistakes early. The final guard is the merge: Brigade checks
the scope and the tests of the exact commit, whatever happened before.

### Credits

Brigade reads the credits of each run while it works. `status` shows them for
each task. New workspaces have these limits, in AI credits (AIC):

```yaml
limits: {run_aic: 100, goal_aic: 500, day_aic: 2000}
```

A run stops at `run_aic`. When a goal (a first task and everything that follows
from it) or the last 24 hours reach their limit, no new work starts. Work that
is already running continues to its own limit, so the total can be a little
higher. Change a limit with `brigade config set /limits/run_aic 60`.

### Check the setup

`brigade doctor` checks Git, the Copilot CLI and its sign-in, each repository,
the test commands, the model catalog, the limits and the sandbox. It names each
problem with its solution and uses no credits.

## Release readiness

A local merge is not a release. QA calls `qa_verdict` with `pass`, `fail`, or
`blocked`, and concrete test evidence. A verdict from before the merge counts,
because a merge keeps the commit. With `qa: after_merge`, name the merged
developer task and its full commit in the verdict. The checkout and
repository must match, and Brigade compares the checked-out files with the
commit: a QA agent that changed a tracked file must restore it and test again. The QA agent still submits its task normally. Messages,
model feedback and `done` alone do not authorize release.

Run `brigade release-check <repo> --commit <full-sha>` before promotion.
It exits nonzero unless the current configured branch head is that exact
Brigade publication and each configured QA agent for the repository has a
completed PASS. For each agent, the most recently recorded verdict on
that publication replaces its previous verdict. The board shows `QA pass`,
`QA FAIL` or `QA blocked` for each finished QA task. A replacement commit needs
fresh evidence. This check does not deploy or alter the repository.

## Knowledge and messages

Agents use the stdio Model Context Protocol (MCP) interface to read their
brief and contacts, propose tasks, send messages, read their inbox, submit
work, or request an allowed cancellation. Messages are data. They grant no
permissions and Brigade does not type them into a busy terminal.
A busy agent gets a short notice after its next tool call when a new message
arrives. `inbox_read` returns the unread messages of an agent and marks them as
read. It also returns `published_sha` for each message. Brigade reads it
from the sender's task at the time of the read, not from the message text.
It is null until that task is merged. When verifying a published handoff,
compare the full SHA with the QA checkout; a merge is not a QA sign-off.

`knowledge_search` searches reviewed facts and selected Markdown files (up to
256 KiB per file). `knowledge_propose` creates a pending entry; it does not
change the search results. Use `brigade knowledge proposals` to read the text,
then `brigade knowledge accept <id>` to commit it and rebuild the index.
`brigade knowledge search "decisions"` and `brigade reindex` are available from
the CLI. Do not select secrets or private documents you do not want to give
to an external model.
