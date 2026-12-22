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

1. A task has one named agent and at most one product repo. Multiple tasks
   can run at once up to `max_runs`, in separate worktrees. Overlapping scopes
   produce audit events; they are not filesystem locks.
2. A run receives a credential in its environment, not in its arguments.
   A private, temporary MCP configuration passes it to the bridge even when
   the harness filters the inherited environment. Normal run cleanup removes this file.
   The client checks the server PID before sending a credential. The host
   checks the local peer process and its session or Job Object. Run credentials
   authorize only run-scoped MCP tools. Operator actions, including policy
   changes, terminal input, knowledge acceptance and merge, are separate.
3. Attach acquires a single keyboard lease. Other clients cannot type into
   the session. Detach or heartbeat expiry releases the lease, not the task.
   PTY output supplies the preview; it never marks a task complete.
4. `task_submit` records a commit, **not** an approval. The operator supplies
   the same full SHA to `merge`. The daemon checks scope, tests that SHA in
   a separate detached worktree, then rechecks state, scope and base while
   serializing the merge. A cancellation during the gate blocks the merge.
   No push, force-merge, automatic rebase or conflict resolution is performed.
5. The SQLite transaction that marks a task merged also records `task.merged`
   and any matching planning tasks. The source-task/rule pair is unique.
   With no configured rule, a merge creates no follow-up task. Failed and
   canceled submissions do not trigger follow-up work.
6. Cancellation revokes run access, interrupts the session, then stops its
   managed process group or Job Object if needed. It does not undo previous
   filesystem writes. Failed, canceled, and submitted worktrees are retained.

The daemon expects exclusive ownership of its workspace state. Do not change
the target checkout concurrently with a merge. Git and SQLite do not share a
transaction: after a machine failure between fast-forward and audit commit,
inspect the branch SHA and audit record; do not replay a merge blindly.

## Trust boundary

**Run this preview only on repositories, harnesses and test commands you
trust, under a non-administrator account.** It separates requests; it does
not isolate hostile code running as your OS user. A linked worktree shares
Git metadata with its parent. The human's home directory, credential store,
and other local resources are not a sandbox. Native launchers and test gates
use an environment allowlist; this does not remove access to credentials on disk.
Use a dedicated account or VM for unfamiliar repositories.

Unix uses a private Unix-domain socket and POSIX PTYs/process groups. Windows
uses a local named pipe, ConPTY, and a Job Object. A trusted Windows bootstrap
waits for job assignment before starting the selected executable. Processes
that leave managed containment and host crashes are outside the cancel
guarantee. On restart, interrupted runs are recorded, not silently resumed;
the daemon never signals a PID saved by a previous process. Ports, simulators,
databases and caches are not isolated in this version.

Not shipped: provider-independent hook enforcement, ACP/headless conformance,
automatic budget-aware retries, dynamic specialist provisioning, distributed
scheduling, or a hosted PR/merge service. The current gate is a local scope
check, a configured executable and explicit human approval, not the full
v2.1 policy compiler. There is no claim of universal model support, measured
cost savings, or a particular cancellation latency.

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
handoffs. Two test functions are fixture executables: the parent tests launch
them inside a gate or harness instead of running them directly.

The [Rust workspace workflow](../.github/workflows/ci.yml) checks pull
requests to `main`, pushes to `main`, and merge-queue candidates. It checks
formatting once. On Windows, macOS, and Linux it runs Clippy, the tests, and
the release CLI (`--version`). It needs no provider account or secret.

For merge protection, require a pull request and the **`Brigade CI gate`**
check from GitHub Actions on the up-to-date commit. This single check reports
success only if formatting and every native job pass. A skipped, canceled,
or failed dependency is not a pass. No path filters exclude documentation
changes.

These checks cover Brigade itself. They do not prove that a live Copilot or
Claude session works: that requires installed CLIs, a login, tool approvals,
and a separate provider conformance pass.
