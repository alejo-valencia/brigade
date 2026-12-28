# Brigade v0.1: implementation and boundaries

Brigade is one Rust executable per platform. `brigade serve` is its daemon
mode; `up` starts it and `ui` connects or starts it. There is no second
binary to install, no network listener, and no JavaScript runtime in Brigade.
Harnesses and project test tools are separate programs.

| Crate | Responsibility |
| --- | --- |
| `brigade-core` | Workspace schema, reviewed configuration, SQLite WAL/FTS5, task transitions and audit events, Git worktrees, scope checks and fast-forward gates |
| `brigade-runtime` | Workspace host and IPC, operator/run authorization, routing, native and YAML launchers, PTY supervision, exclusive input leases, MCP stdio bridge |
| `brigade` | CLI, setup wizard, Ratatui board, keyboard attach, offline fixture and end-to-end lifecycle tests |

## What is enforced through Brigade

1. A task has one named agent and at most one product repo. Up to `max_runs`
   can prepare or run concurrently. A repository-backed task gets a standalone
   checkout at `.brigade/worktrees/<repo>/t-<id>` and a separate snapshot
   directory of Git pack files. Each receives objects reachable from the assigned base. No
   remotes, Git configuration, refs, hard links or object alternates are
   copied from the operator checkout. Overlap events are advisory, not locks.
2. A run receives a credential in its environment, not in its arguments.
   A private, temporary MCP configuration passes it to the bridge even when
   the harness filters the inherited environment. Normal run cleanup removes this file.
   The client checks the server PID before sending a credential. The host
   finds the run of a local peer process by its session and by its parents,
   because a harness can start shells in their own sessions. An agent that
   drops its credential is still that agent, not the operator. Run credentials
   authorize only run-scoped MCP tools. Operator actions, including policy
   changes, terminal input, knowledge acceptance and merge, are separate.
3. Attach acquires a single keyboard lease. Other clients cannot type into
   the session. Detach or heartbeat expiry releases the lease, not the task.
   PTY output supplies the preview; it never marks a task complete.
4. `task_submit` records a commit, **not** an approval. The run's MCP bridge
   checks its own checkout and exports the committed delta as a Git pack. The
   daemon imports object data, not worker Git commands or settings. In a
   freshly initialized repository it checks the pack with `index-pack --strict`,
   validates history and scope, and exports only the reachable delta. Only
   pack data persists in the snapshot directory. SQLite holds the base SHA,
   submitted SHA, and target settings fingerprint. Reviews and gates reconstruct
   the snapshot; they never load configuration from the snapshot directory.
   Further worker edits cannot change which object Brigade reviews.
   `brigade review` shows the SHA and gate argv. `merge` requires both that
   SHA and a matching, one-use review ID. The daemon runs the reviewed program
   in an independent detached checkout. Before running tests it prepares a
   promotion pack and records the materialized bytes (SHA-256), file types,
   executable bits on Unix, and symlink targets. After the test it checks
   that manifest and the detached HEAD without running Git in the gate.
   A failed or timed-out gate keeps its process containment and temporary
   checkout until teardown completes. Final publication is serialized per
   target repository. The `submitted` to
   `publishing` transition is the cancellation cutoff; no Git import or merge
   holds the global host lock. Before merging, Brigade previews how the
   target would check out changed files with its own attributes and settings,
   and compares retained files with the tested bytes. A mismatch stops
   publication. File collisions are checked before entering `publishing`,
   and the merge itself refuses to overwrite ignored operator files.
   No push or force-merge is performed. If the target branch moved, Brigade
   replays the submission on the new head in a private repository
   (`git merge-tree`), which gives a new commit that needs its own tests and
   review. A conflict publishes nothing and returns to the developer.
5. By default a merge needs a pass from every QA agent of the repository on the
   exact commit, and Brigade checks this again when the last test run ends. A
   pass stays valid for a replayed commit only if the two changes touched
   different files. A QA agent records an immutable verdict for one developer task and commit.
   Before Brigade accepts it, it compares every tracked file in the QA checkout
   with that commit in a fresh copy, without running Git in the agent's
   checkout. `release-check` needs the most recent verdict of each QA agent
   to be a pass for the current branch head. The verdict is the judgment of a
   model. Brigade proves which commit it judged and which commands ran, not that
   the judgment is right.
6. The SQLite transaction that marks a task merged also records `task.merged`
   and any matching planning tasks. The source-task/rule pair is unique.
   With no configured rule, a merge creates no follow-up task. Failed and
   canceled submissions do not trigger follow-up work.
7. Cancellation revokes run access, interrupts the session, then stops the
   processes of the run, including shells in other sessions. It also cancels QA
   of that work and queued tasks that need it. It does not undo previous
   filesystem writes. Failed, canceled, and submitted worktrees are retained.

The daemon expects exclusive ownership of its workspace state. Do not change
the target checkout concurrently with a merge. Git and SQLite do not share a
transaction: after a machine failure between fast-forward and audit commit,
inspect the branch SHA and audit record; do not replay a merge blindly.
After a host restart, an interrupted `publishing` task is marked failed for
that inspection, not retried.

## Trust boundary

**Run this preview only on repositories, harnesses and test commands you
trust, under a non-administrator account.** It separates requests; it does
not isolate hostile code running as your OS user. Workers and gates no longer
share the target's Git metadata or inherit its remote/credential-helper
configuration. Launchers and gates use an environment allowlist, disable Git
credential prompts, and skip global/system Git configuration by default.
Copilot runs the shell commands of developers and QA in the macOS sandbox, so
they cannot read the operator's private files, the operator credential or the
workspace database. Copilot's own file tools run outside that sandbox; Brigade's
hook applies the same limits to them. Test gates and agents with
`sandbox: false` are not limited: they can access everything that the human can.
A sandboxed build can read package registry settings and can reach the internet.
Use a dedicated account or VM for unfamiliar repositories.

This transfer method copies reachable base history into independent stores.
It costs disk space and startup I/O; it is not a sparse clone. The worker's
compressed submission is limited to 256 MiB. Use a full local repository
without sparse checkout, skip-worktree entries, Git submodules, or tracked
checkout filters (including Git LFS).
Brigade rejects repository config includes, worktree redirects and custom
filter/merge drivers. It separately reads the operator's effective Git policy
(including system, global, conditional and branch settings) and refuses a
target requiring signed-merge verification or nonempty branch merge options.
It does not switch off signature verification to publish.
It disables hooks for daemon Git operations and bounds each Git subprocess
to 120 seconds. Changes to the target's Git settings or local attributes
invalidate the task's baseline. Reviews bind the executable path and exact
arguments, not the contents of external tools, dependencies or services.
Use `./path` to approve a program from the tested commit rather than a
program found on `PATH`.

Unix uses a private Unix-domain socket and POSIX PTYs. It signals the owned
process group while its directly spawned leader still pins the group ID.
It also remembers every process that descends from the run, with its start time,
and stops only a process whose number and start time both still match. A
process that detaches from the run before Brigade sees it can escape. This version supports macOS only.
The source still contains the Windows and Linux process code of an earlier
preview; nothing tests it now. Processes
that leave managed containment and host crashes are outside the cancel
guarantee. On restart, interrupted runs are recorded, not silently resumed;
the daemon never signals a PID saved by a previous process. Ports, simulators,
databases and caches are not isolated in this version.

Every event of a Copilot run goes through `brigade hook`, which Copilot starts
from the run's own hook file. It blocks edits outside the scope, reads outside
the checkout, and all tools after a cancel. It tells a busy agent about new
messages, reports a question to the operator, and sends an agent back to work
at most two times if it stops without submitting. A hook that fails blocks the
tool call. A hook that times out does not, so these checks are early warnings
and the merge check on the exact commit stays the final guard.

Not shipped: other harnesses with these hooks, automatic budget-aware retries,
dynamic specialist provisioning, distributed scheduling, or a hosted PR/merge
service. There is no claim of universal model support, measured cost savings, or
a particular cancellation latency.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The offline suite launches the real host and MCP bridge, creates two actual
Git repositories, and runs agents in managed PTYs. It covers competing
keyboard owners, canceled work during a running gate, failed tests, exact
commit approval, protected file history, knowledge review and merge-triggered
handoffs. A second set of offline agents runs the complete flow: a planted bug,
failed tests, the correction limit, task order, parallel changes, a conflict,
undo and blocked QA. It also checks that adaptive routing passes the selected model ID
to the harness, learns from finished runs, and leaves over-budget tasks
queued. Fixture executables run inside managed agent and gate terminals.

The [Rust workspace workflow](../.github/workflows/ci.yml) checks every pushed
branch, pull requests to `main`, and merge-queue candidates. It checks
formatting once, then runs Clippy, the tests, and the release CLI (`--version`)
on an Intel macOS runner. A `v*` tag also runs that suite on Apple Silicon. The
gate requires every scheduled runner to pass. No provider account or secret is
needed.

The `main` branch accepts a commit only if the **`Brigade CI gate`** check from
GitHub Actions passed on it. This single check reports
success only if formatting and every native job pass. A skipped, canceled,
or failed dependency is not a pass. No path filters exclude documentation
changes.

A second suite drives the **real Copilot CLI** through the real host. A small
scripted model on the local computer asks for good and bad actions, so the suite
needs no account, network or credits:

```sh
cargo test -p brigade --test copilot -- --ignored
```

It runs a task from start to merge without a question, sends an agent back that
stops early, lets the operator answer a question, cancels work and checks that
no process stays alive, and attacks the limits: pushing, using GitHub, acting as
the operator, using another credential, editing outside the scope, reading
private files, and changing its own rules. It does not measure how well a real
model works.
