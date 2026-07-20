# AgentSwarm

AgentSwarm is a privacy-oriented macOS walking skeleton for a local AI software-engineering
control plane: one planning Brain, focused parallel workers, project-owned memory, Git
worktree isolation, verification before acceptance, and a native task dashboard.

> **Development status — not production-safe.** This repository proves core state,
> persistence, dispatch, worktree, verification, integration, API, and UI paths. It does not
> yet prove the promise that arbitrary agent processes can never read user data outside the
> selected project, and it is not a finished autonomous coding product. Use only disposable,
> secret-free repositories while evaluating it. Start with the [security
> model](docs/security.md).

## What is implemented

- Rust CLI and loopback-only HTTP service.
- Pure deterministic Brain that creates an explicit four-task DAG and accepts only passing
  typed evidence.
- Six visible states: `TODO -> READY -> RUNNING -> VERIFY -> DONE`, with visible failure and
  retry edges.
- Project-local SQLite/WAL schema v2 state, Markdown memory, Obsidian vault layout, FTS5
  search, event history, deterministic task-board projection, and a singleton durable
  integration-publication intent. Canonical SQLite commits are followed by serialized,
  best-effort repair of the applicable Markdown, event-log, and FTS mirrors.
- Transactional roadmap creation and atomic `READY -> RUNNING` task claims prevent partial
  roadmap persistence and double-claiming by cooperating controllers.
- Concurrent candidate execution capped by configuration, using one Git worktree and branch
  per attempt.
- A project-local OS file lease at `.project-ai/runtime/controller.lock` serializes each
  one-batch controller and each complete bounded loop across processes; a simultaneous
  scheduler fails closed.
- Pinned MCO 0.10.8 worker adapter with explicit providers and scope flags. A worker succeeds
  only for a zero process exit plus valid JSON reporting `PASS`, `COMPLETED`, no provider
  failures, and success from every configured provider.
- Contract/diff checks, an always-on managed-control-plane boundary, and ordered tests,
  lint, format, static-analysis, security, and architecture evidence.
- Git preflight rejects tracked or repository-local attributes that select filter/merge
  drivers or working-tree encoders. Workers cannot change any `.gitattributes` file.
- Candidate/integration worktree Git markers must resolve to matching in-project
  administration records; candidate `HEAD` must remain on its assigned branch.
- On Unix, changed regular files with more than one hard link are rejected, and the strict macOS
  canary verifies that a child cannot hard-link a protected project sibling into its
  writable worktree.
- Post-merge paths are re-collected from the actual integration commit, rechecked for
  contract/symlink/hard-link/submodule policy, and required to equal the branch-verified
  candidate set.
- After each executable-gate sequence, the runtime rechecks expected `HEAD`, worktree
  administration, and clean nonignored status; integration also proves its pre-gate path set
  did not change.
- Worker, verifier, and Git stdout/stderr are drained concurrently while retaining a bounded
  prefix; after the direct process exits or times out, AgentSwarm terminates its dedicated
  process group before accepting the worktree.
- Serial merge-candidate verification and compare-and-swap publication to
  `refs/heads/agentswarm/integration`; before Git CAS, SQLite records the exact old/new commit
  pair. Restart recovery reconciles that intent with the actual ref, and accepted task state,
  acceptance evidence, and intent deletion commit atomically. The user's checked-out branch
  is not changed.
- Best-effort forced removal of dirty candidate and transient integration worktrees;
  orchestrator-observed cleanup failures remain visible as `runtime.cleanup_failed` events.
  Cleanup after a successful integration ref update is warning-only and cannot reverse it.
- SwiftUI macOS 14+ dashboard with project picker, ordered security-scoped bookmark handling,
  loopback-only request/redirect checks, stale-response suppression, revision-aware latest-
  verification cache refresh, duplicate-safe evidence rows, task board, memory view, task
  detail, and a button that dispatches one bounded ready batch.
- Exact upstream pins and provenance for MCO and Agent Orchestrator.

## What is not implemented or proven

- AO/tmux is not the active scheduler/runtime. AO 0.10.3 is pinned, and `doctor`/`health`
  report only whether its configured file exists. A project-local environment adapter
  exists, but workers currently use AgentSwarm's native Git-worktree runtime.
- The Brain is deterministic scaffolding, not DeepSeek or another model. It does not edit
  files or run commands, but it also does not understand or replan a real project.
- Remote-provider authentication/networking does not yet compose with strict Seatbelt
  confinement. A real MCO worker run is environment-dependent and is not a local-privacy
  guarantee.
- `run-once` applies restart recovery under a controller lease before one batch. `run-loop`
  holds the mutex and lease for its entire bounded run, recovers once, and automatically
  retries dependency-safe failures while attempt budget remains. `serve` performs startup
  recovery under a lease. Inspection opens do not recover tasks. Recovery reconciles a
  journaled integration CAS, but still cannot reconnect a process or resume a pinned attempt,
  and the lease is not a general transaction protocol for arbitrary concurrent state
  mutations.
- The SwiftUI app does not launch the backend, plan/create/retry tasks, or publish accepted
  work. It polls state, reads latest evidence through an indexed route, and can request one
  `run-once` batch from an already-running backend.
- Process cleanup stops/kills the original dedicated group and bounds retained pipe output,
  but it does not prove control over a malicious descendant that creates a new session; CPU,
  memory, process-count, and disk quotas are absent.
- No production-signed or notarized App Sandbox build, packaged helper, independent security
  audit, or production release exists.

The full split between implemented behavior and intended guarantees is in [V1
architecture](docs/architecture-v1.md).

## Requirements

- macOS for the intended strict worker profile and SwiftUI app; the Rust library can compile
  elsewhere, but strict mode has no equivalent non-macOS OS sandbox.
- Git with an initial commit in the selected project.
- Rust stable 1.89 or newer, with `rustfmt` and Clippy.
- Node.js 18+, npm, and Python 3.10+ for the pinned MCO wrapper/runtime.
- Swift 6 / Xcode command-line tools for the macOS package.
- An explicitly selected MCO provider CLI for a real worker run. Provider installation,
  authentication, network behavior, and permissions remain the operator's responsibility.

## Build and verify this repository

Install exact upstream command packages:

```bash
npm ci --prefix tools
tools/node_modules/.bin/mco --version
tools/node_modules/.bin/ao --version
```

Expected npm package pins are MCO 0.10.8 and AO 0.10.3. The current AO artifact reports
`ao version dev`; see [upstream
provenance](docs/upstream-provenance.md#license-discrepancy-to-resolve) before redistributing
it.

Build and test the Rust control plane:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo build
```

This repository directs Rust output to `.build/rust/`, so the debug executable is
`.build/rust/debug/agentswarm`.

Build and test the macOS package:

```bash
swift build --package-path apps/macos
swift test --package-path apps/macos
```

If using the repository-local Rust toolchain created during bootstrap, point Rustup and
Cargo at it for the current shell:

```bash
export RUSTUP_HOME="$PWD/.toolchains/rustup"
export CARGO_HOME="$PWD/.toolchains/cargo"
export PATH="$CARGO_HOME/bin:$PATH"
```

These variables are development conveniences, not application runtime configuration.

## Quick start: control-plane walkthrough

Configured MCO and AO executable paths may be relative or absolute, but `ProjectSandbox`
must resolve them *inside the selected project* before execution or doctor/health presence
reporting. AO remains presence-reported rather than invoked. This repository already has
the required `tools/package.json`; the simplest walking-skeleton exercise is therefore to
use a disposable checkout of AgentSwarm itself. Supporting a separately bundled tool runtime
for arbitrary projects remains open architecture work.

Initialize project-owned memory and create `agentswarm.toml`:

```bash
.build/rust/debug/agentswarm --project . init \
  --goal "Exercise the AgentSwarm walking skeleton"
```

Run preflight checks:

```bash
.build/rust/debug/agentswarm --project . doctor
.build/rust/debug/agentswarm --project . doctor --json
```

`doctor` checks that memory exists, the selected directory is a Git top level whose `.git`
is a real directory at that root (linked-worktree and symlinked Git directories are
rejected), and that it has an initial commit. It also checks that tracked and local Git
attributes do not select filter/merge drivers or working-tree encoders, configured MCO/AO
files exist, and strict mode can find `sandbox-exec`. It does not authenticate providers,
run MCO/AO, or prove the sandbox. Absolute configured tool paths are accepted only when they
resolve within the selected project.

Create the deterministic roadmap and inspect its persisted tasks:

```bash
.build/rust/debug/agentswarm --project . plan \
  --goal "Exercise the AgentSwarm walking skeleton"
.build/rust/debug/agentswarm --project . task list
.build/rust/debug/agentswarm --project . task list --json
```

Planning validates the complete task set and dependency DAG, then stores the active goal,
all tasks, root releases, and their events in one SQLite transaction. The rich
`brain/roadmap.md` view is written afterward on a best-effort basis and can remain stale if
that write or reindex fails; open-time projection repair does not reconstruct its rationale.
Planning is not idempotent: each call creates another four tasks. Do not repeat it expecting
an update to the existing roadmap.

You can add one explicit task instead:

```bash
.build/rust/debug/agentswarm --project . task add \
  --title "Improve operator notes" \
  --worker documentation \
  --goal "Clarify the development-only workflow" \
  --allow README.md \
  --allow docs \
  --forbid .project-ai/brain \
  --time-budget-seconds 900 \
  --token-budget 12000 \
  --expected-output "Accurate Markdown documentation" \
  --validation "Configured gates pass" \
  --priority 20
```

The command returns a task ID in `TODO`. Release it explicitly:

```bash
.build/rust/debug/agentswarm --project . task ready <task-id>
```

## Running workers

Review `agentswarm.toml`, [the security limitations](docs/security.md), the working tree, and
the provider's MCO dry-run before dispatch. The AgentSwarm CLI does not currently provide a
separate approval preview.

Run one ready batch or the bounded loop:

```bash
.build/rust/debug/agentswarm --project . run-once
.build/rust/debug/agentswarm --project . run-loop
```

`run-once` launches at most `max_parallel_workers` candidate futures and integrates passing
results serially; each selected task is atomically claimed before its worker starts, which
increments its attempt count, clears its prior error, and records `task.claimed`. It leaves
failures visible for an explicit retry. `run-loop` holds the project controller lease for
the whole bounded loop and automatically moves a dependency-safe `FAILED` task back to
`READY` while `attempts < max_attempts`. It continues
after such failures and stops on completion, no progress or a terminal/non-retryable
failure, or `max_loop_iterations`. Its aggregate `failed` count includes failed attempts
even when a later attempt reaches `DONE`.

With the default remote Codex provider, strict network and fresh per-command local-home
rules may prevent authentication or remote access. Disabling `strict_sandbox` makes
execution less safe and is not a production workaround. Use a disposable repository and
treat a real provider smoke test as an unresolved integration/security exercise.

Inspect results without moving your current branch:

```bash
.build/rust/debug/agentswarm --project . task list
.build/rust/debug/agentswarm --project . task verification <task-id>
git log --oneline --decorate refs/heads/agentswarm/integration
git diff HEAD..refs/heads/agentswarm/integration
```

AgentSwarm does not merge into `main`. Publication is a separate human decision.

To retry a failed task:

```bash
.build/rust/debug/agentswarm --project . task retry <task-id>
```

The command checks dependencies, transition legality, and the stored attempt maximum.
Inspect `attempts`, failure evidence, and any remaining worktree/branch before retrying.
Candidate worktrees should normally have been force-cleaned; a remaining worktree signals a
cleanup failure or crash, while task branches are not pruned automatically.

## Memory and Obsidian

Search project Markdown with SQLite FTS5 syntax:

```bash
.build/rust/debug/agentswarm --project . memory "SQLite"
.build/rust/debug/agentswarm --project . memory 'architecture AND sandbox' --limit 10
```

Open `.project-ai/` as the Obsidian vault. SQLite owns task/verification state;
`tasks/current.md` and `memory/current-sprint.md` are deterministic managed views. The
sprint view contains the active/project goal plus task statuses and attempt counts. See
[Project memory and
Obsidian](docs/memory.md) for ownership, indexing, backup, and recovery rules.

Canonical database changes succeed or fail independently of those derived files. Projection
writers serialize through `.project-ai/runtime/projection.lock` and repair the mirrors
best-effort after a commit; a later store open performs a strict repair. Readers should
therefore treat SQLite as authoritative if a process crashes or a projection warning occurs.

## Local API and macOS dashboard

Start the fixed-project backend:

```bash
.build/rust/debug/agentswarm --project . serve --bind 127.0.0.1:18790
```

In another terminal:

```bash
curl -s http://127.0.0.1:18790/health
swift run --package-path apps/macos AgentSwarm
```

Choose the same project root in the app. The app polls snapshots every five seconds and can
dispatch one bounded batch with **Run Ready Tasks**. It does not start the server or offer
planning, task creation/retry, or publication. The server rejects non-loopback bind addresses
but has no authentication; do not proxy or tunnel it. Mutating requests reject every
`Origin` header. Every project-data route requires `X-AgentSwarm-Project-Root` to equal
`sha256:<64 lowercase hex digits>`, computed from the canonical project's UTF-8 path;
`/health` is the only unbound route. This avoids transmitting the raw path on every request
and blocks ordinary browser-origin writes and wrong-project request mixups, but `/health`
reports the bound root. Any same-user local process can compute and forge the hash, read
project data, or request execution.

Inspection commands such as task listing, verification lookup, memory search, and `doctor`
do not apply recovery transitions merely by opening `MemoryStore`. Execution cycles take a
non-blocking OS file lease at `.project-ai/runtime/controller.lock` after the in-process
mutex; a second simultaneous scheduler for the same project fails closed instead of
dispatching or integrating concurrently. Prefer the existing server's API while a batch is
active. Outside that scheduler lease, arbitrary concurrent state mutations are not covered
by a general transaction or authorization protocol.

Available routes:

| Method | Route | Project-root binding |
| --- | --- | --- |
| `GET` | `/health` | Unbound; reports the server's fixed root |
| `GET` | `/api/state` | Header required |
| `GET`, `POST` | `/api/tasks` | Header required; `POST` also rejects `Origin` |
| `POST` | `/api/tasks/{id}/ready` | Header required; rejects `Origin` |
| `GET` | `/api/tasks/{id}/verification` | Header required |
| `POST` | `/api/run-once` | Header required; rejects `Origin` |
| `GET` | `/api/events?after=<sequence>&limit=<1..1000>` | Header required |

Every `/api/*` request requires the SHA-256 project-binding header. The three POST
operations—task creation, ready/retry, and `run-once`—additionally reject an `Origin`
header. For example, from the selected project:

```bash
project_root="$(pwd -P)"
project_binding="sha256:$(printf '%s' "$project_root" | shasum -a 256 | awk '{print $1}')"
curl -sS \
  -H "X-AgentSwarm-Project-Root: ${project_binding}" \
  http://127.0.0.1:18790/api/state
curl -sS -X POST \
  -H "X-AgentSwarm-Project-Root: ${project_binding}" \
  http://127.0.0.1:18790/api/run-once
```

The hash confirms the daemon's already-bound project; it does not select a different one and
is not an authentication secret. The Swift client standardizes and resolves symlinks in its
selected root, hashes the canonical UTF-8 path, and sends only that binding on project-data
requests. It does not duplicate the root in query strings. The client accepts only HTTP
loopback endpoints and follows only redirects that remain valid loopback HTTP URLs; it does
not require a redirect to retain the original loopback host or port.

## Configuration

`init` creates `agentswarm.toml` from [the example](agentswarm.example.toml). The main
controls are:

```toml
[project]
max_parallel_workers = 4
max_loop_iterations = 50
strict_sandbox = true
default_branch = "main" # validated as nonempty; not yet used by integration

[integrations]
mco_command = "tools/node_modules/.bin/mco"
ao_command = "tools/node_modules/.bin/ao"
worker_provider = "codex" # comma-separated explicit MCO providers are accepted
runtime = "native"        # the sole accepted runtime; other values fail configuration
```

Keep `worker_provider` to one provider for mutation runs. Although MCO accepts a
comma-separated team, the current adapter would let that team operate in the same task
worktree, and AgentSwarm neither caps MCO's internal provider fan-out nor computes its own
consensus. Multi-provider write coordination is not a production-safe feature yet.

Configuration rejects a symlinked or nonregular `agentswarm.toml` and fails closed on unknown
TOML fields. The default branch must be nonempty;
provider-list entries must be nonempty; `runtime` must be `native`; and each verification
step must have a supported kind, nonempty command, and positive timeout. A nonempty explicit
step list must contain at least one `required = true` executable gate; an all-optional list is
rejected. A typo does not silently fall back to a default.

Verification steps execute in order and fail closed when `required = true`. If no steps are
configured and repository-marker detection finds none—or a runtime caller somehow supplies
only optional steps—verification records failed `StaticAnalysis` evidence rather than
accepting on internal checks alone. Commands are tokenized into executable/arguments without
shell expansion. Auto-detected Swift packages run `swift test --disable-sandbox` (with
`--package-path apps/macos` for that layout) and record `Tests` evidence. See [Verification
and recovery](docs/verification-and-recovery.md) before adding repository-provided commands.

## Documentation

- [V1 architecture](docs/architecture-v1.md)
- [Task lifecycle and worker contract](docs/task-lifecycle.md)
- [Project memory and Obsidian](docs/memory.md)
- [Verification and recovery](docs/verification-and-recovery.md)
- [Security model and threat analysis](docs/security.md)
- [Research notes and primary sources](docs/research-notes.md)
- [Upstream provenance and licensing](docs/upstream-provenance.md)
- [Third-party notices](NOTICE.md)

## Licensing and provenance

AgentSwarm is licensed under the repository's [MIT License](LICENSE).

MCO 0.10.8 declares MIT. Agent Orchestrator v0.9.2 is MIT, while the installed AO 0.10.3
npm manifests say MIT and the corresponding tagged source says Apache-2.0. That discrepancy
must be clarified before bundling AO. Exact primary-source links and required preservation
guidance are in [Upstream provenance and licensing](docs/upstream-provenance.md) and
[NOTICE.md](NOTICE.md).
