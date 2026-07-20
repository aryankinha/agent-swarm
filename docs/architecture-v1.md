# V1 architecture

AgentSwarm is a local control plane for planning, dispatching, verifying, and remembering
software work in one selected Git project. The repository currently implements a
deterministic walking skeleton around that architecture. It is intentionally not described
as a production autonomous engineering system.

## System context

```text
                         polling / run one batch
  User <--------> macOS SwiftUI app -------------------+
    |                                                   |
    | CLI                                               v
    +------------------------------------------> loopback HTTP API
                                                        |
                                                        v
                                              Rust Orchestrator
                                      +-----------+-----------+
                                      |           |           |
                                      v           v           v
                              deterministic   project     scheduler /
                                  Brain        memory      verifier
                                                          |       |
                                                          v       v
                                                        MCO    Git worktrees
                                                          |       |
                                                          v       v
                                                     agent CLIs  integration ref

  Agent Orchestrator (AO): pinned and file-presence checked; execution integration is
  scaffolded, not active in the walking-skeleton run path.
```

There are two control surfaces:

- the `agentswarm` CLI owns initialization, planning, task management, execution, memory
  search, preflight/file-presence reporting, and starting the API;
- the SwiftUI application is currently a limited local control surface. It selects one
  folder, retains a security-scoped bookmark, polls and renders task/memory/evidence state,
  and can request one bounded `run-once` batch. It does not launch or supervise the Rust
  process, plan/create/retry tasks, or publish the integration ref.

## Implemented versus intended

| Capability | Walking skeleton | Production/V1 guarantee still required |
| --- | --- | --- |
| Brain | Pure `Brain` trait plus a deterministic four-task roadmap, validated transactional DAG persistence, and boolean evidence decision | Replaceable model-backed planner, model/run provenance, meaningful planning/replanning policy |
| Parallel workers | Up to `max_parallel_workers` candidates launched with a Tokio `JoinSet`; tasks are atomically claimed, while a project-local OS file lease serializes a one-batch run or complete bounded loop across processes | Durable attempt ownership/heartbeats, cancellation, resource quotas |
| Provider abstraction | `WorkerAdapter`; production path invokes pinned MCO 0.10.8 with an explicit provider set and strict path arguments, then validates its terminal JSON semantics | Auth/network story inside the packaged sandbox, provider-identity/consensus validation, capability and cost enforcement |
| Runtime isolation | Project-local Git worktree per attempt; branch/integration refs; best-effort forced cleanup with failure events | AO/tmux runtime supervision, durable attempt records, live-process recovery, startup cleanup reconciliation |
| Agent Orchestrator reuse | Exact AO 0.10.3 package pin, doctor/health file-presence visibility, and project-local AO environment helper | AO is not invoked by the scheduler today; `runtime` config is not an active switch |
| Verification | Rename-aware branch and actual-merge path collection; contract/symlink/hard-link/submodule checks; at least one required executable gate; post-verifier HEAD/clean/path immutability checks; stored evidence | Adversarial Git/filesystem edge cases, independent security/architecture policies, malicious-build isolation |
| Integration | New attempts inherit the current integration ref; detached merge worktree; controller lease, exact-commit durable publication intent, compare-and-swap update of `agentswarm/integration`, and restart reconciliation; post-CAS cleanup is non-authoritative | Conflict retries, durable worktree cleanup inventory/startup reconciliation, broader crash injection |
| Memory | Project-local Markdown, SQLite/WAL schema v2, FTS5, transactional roadmaps, atomic task claims, singleton integration-publication journal, serialized best-effort projections, explicit recovery under the execution-controller lease | File watching, conflict handling, attempt/runtime reconstruction, supported backup/migration |
| API | Loopback-only Axum routes, SHA-256 project binding, structured errors, and indexed latest-verification lookup | Authentication/private IPC, API versioning, request limits, full CLI parity |
| macOS UI | Project picker/bookmark, loopback-only redirects, stale-response suppression, six-column board, memory/task detail, five-second polling, one-batch dispatch | Signed/notarized App Sandbox inheritance proof, backend lifecycle, planning/task/retry/publication controls, reconnect/event replay |
| Completion | All persisted tasks must be `DONE`; run loop has a configured cycle bound | Evidence-based project-level acceptance, no-progress analysis, explicit human publication |

## Rust component boundaries

### `domain` and `state_machine`

Own the serializable task/contract/roadmap/evidence types and the only legal visible state
transitions. These modules have no process or filesystem capability.

### `brain`

Defines a synchronous, pure decision port. A Brain receives an immutable project snapshot
or typed verification evidence. The trait exposes no filesystem, Git, shell, worker, or
database handle.

`DeterministicBrain` is the only implementation in this tree. Planning always creates the
same shape:

1. architecture;
2. implementation, dependent on architecture;
3. testing, dependent on implementation;
4. documentation, dependent on implementation.

This proves dependency wiring and role separation. It does not understand an arbitrary
project, call DeepSeek, achieve model consensus, or automatically revise a plan.

### `memory`

`MemoryStore` owns `.project-ai/`, SQLite schema creation, tasks, events, verification
reports, managed Markdown projections, and FTS5 indexing. State transitions and their
database events commit together. Complete roadmap creation is one transaction, and task
claims use immediate transactions with conditional state updates. Canonical database changes
commit before derived mirrors; a separate `projection.lock` serializes best-effort event,
board, sprint, and FTS repair, while open-time synchronization repairs strictly. Controller
paths and SQLite sidecars are revalidated as no-symlink owned paths, and the main database
uses SQLite `NOFOLLOW`; check/use races remain. Schema v2 also stores one exact pending
integration publication and reserves its `VERIFY` task against ordinary state writers until
the intent is completed or aborted. See [Project memory and Obsidian](memory.md).

### `security`

`ProjectSandbox` resolves project-relative paths and contracts. Each `CommandRunner` launch
gets a fresh UUID scratch tree for synthetic home/tmp/cache state. In strict macOS mode the
controller also creates a unique Seatbelt profile outside the command-writable roots; the
profile grants writes only to the requested workspace and that launch's scratch. The command
timeout covers explicit stdin transfer as well as process completion. Stdout and stderr are
drained concurrently while retaining only a bounded prefix. After waiting for the direct
leader, the runner stops and kills the dedicated process group and finalizes its pipes before
the worktree is inspected. See [Security model](security.md) before interpreting “sandbox.”

### `provider`

`WorkerAdapter` is the worker execution port. `McoWorkerAdapter` sends a JSON contract on
stdin to:

```text
mco run --repo <worktree> --file - --providers <explicit-list>
        --target-paths <scope> --allow-paths <scope>
        --task-id <task-id> --review-hard-timeout <seconds>
        --execution-mode write --enforcement-mode strict
        --result-mode stdout --json
```

The configured task time budget becomes both the MCO hard timeout and the outer process
timeout, including transfer of the JSON contract on stdin. MCO's bounded combined evidence
output and exit code are stored as worker evidence. Success requires a zero exit and a
parseable JSON envelope whose decision is `PASS`, terminal state is `COMPLETED`, failure
count is zero, and
success count equals the configured provider count. This validates aggregate semantics and
counts, not individual provider identities or independent consensus. The adapter currently
uses only allowed paths in MCO flags; forbidden paths remain in the JSON contract and are
enforced on the collected diff by AgentSwarm.

`MockWorkerAdapter` exists for deterministic Rust tests but is not selectable from the
production CLI.

### `runtime`

`GitWorktreeRuntime` requires the selected folder to be the Git top level, requires `.git`
there to be a real directory whose resolved common directory is exactly that root `.git`,
and requires an initial commit. Symlinked `.git` directories and linked-worktree roots are
rejected.

Each attempt creates:

```text
branch:   agentswarm/task/<task-id>/<attempt>
worktree: .project-ai/worktrees/<task-id>-<attempt>
```

The runtime accepts a task ID for these names only when it is 1–80 ASCII alphanumeric,
hyphen, or underscore characters. It rejects unsafe IDs instead of deleting characters and
risking a collision.

The system—not the Brain—collects, scope-checks, stages, and commits worker changes. On Unix,
any changed regular file whose link count exceeds one is rejected before acceptance; strict
macOS canaries also prove that a child cannot create a hard link from a protected project
sibling into its writable worktree. Passing candidates are merged into a detached integration
worktree. `update-ref` advances `refs/heads/agentswarm/integration` only if its old value still
matches. Before that call, the orchestrator durably records the task and distinct old/new
lowercase 40- or 64-hex commit IDs in SQLite.

Preflight reads every tracked `.gitattributes` blob in `HEAD` plus the common Git
directory's `info/attributes`, and rejects `filter`, `merge`, or
`working-tree-encoding` assignments. Changed-path acceptance rejects any worker-created,
modified, renamed, or deleted `.gitattributes` file, even if the task contract otherwise
allows it.

After Git creates a candidate or integration worktree, the runtime requires its `.git`
marker to be a bounded regular file whose canonical target is directly below the selected
repository's `.git/worktrees`. That administration record's `gitdir` must resolve back to
the same marker. Candidate administration `HEAD` must also name the exact assigned task
branch; integration worktrees are intentionally detached. These checks run again before
candidate diff collection and after integration merge.

Candidate and integration worktree removal uses `git worktree remove --force` so dirty or
conflicted trees are cleaned best-effort. Cleanup failures observed by the orchestrator are
logged and mirrored as `runtime.cleanup_failed` events. Cleanup is not an acceptance
transaction: once the compare-and-swap ref update succeeds, a later integration-worktree
removal failure is an operational warning and does not report the accepted commit as failed.
There is still no durable worktree inventory or startup reconciliation for cleanup failures.

Git is invoked as `/usr/bin/git` with argument vectors, a fresh per-subprocess
`.project-ai/runtime/scratch/git-manager/<UUID>/` home/tmp tree, a minimal environment,
disabled system/user configuration, hooks redirected to `/dev/null`,
commit signing disabled, `core.fsmonitor=false`, `core.attributesFile=/dev/null`, terminal
prompts disabled, replacement objects ignored through `GIT_NO_REPLACE_OBJECTS=1`, and a
fixed `cat` pager. Each Git subprocess has a 300-second hard timeout and kill-on-drop. In
strict mode on macOS those Git operations also run inside a no-network, controller-created
unique Seatbelt profile that can read the project but write only `.git`,
`.project-ai/worktrees`, and that subprocess's scratch. The profile itself is not writable
by Git. The hostile-smudge fixture
is rejected by attribute preflight without mutating the user's main checkout or its outside
canary. Other repository-local configuration remains untrusted input within the forced
settings and allowed Git paths.

Git stdout/stderr use the same concurrent bounded drain and dedicated process-group cleanup
as other commands. The runner waits for the direct leader, stops and kills the original
group, and requires pipe finalization before interpreting the result. This cleans ordinary
background descendants, but a malicious child that deliberately creates a new session or
leaves the process group is not proven terminated. In strict macOS mode it is intended to
inherit the same filesystem/network profile, which is confinement rather than lifecycle
control and still needs packaged validation.

`AoCliAdapter` currently only computes project-local `AO_DATA_DIR`, `AO_RUN_FILE`, and
`TMUX_TMPDIR` values. The scheduler does not call the AO executable. This is an integration
seam, not reuse of AO's active session manager.

The safer AO concepts that *are* adapted locally are the replaceable runtime boundary,
project-local runtime state, branch/worktree isolation, explicit session-shaped metadata,
and serialized lifecycle/integration decisions. AgentSwarm does not copy AO internals or
claim AO's runtime guarantees.

### `verification`

Runs internal scope/control-plane rules and then configured executable-plus-argv commands
in order. An explicit nonempty configuration must include a required gate; runtime defense
also records failed `StaticAnalysis` evidence if configuration/detection yields no gate or
only optional gates. After branch gates, the runtime revalidates worktree administration,
assigned branch, exact candidate `HEAD`, and clean nonignored status. After merge, it
re-collects the actual previous-integration-to-merge paths, reapplies policy, runs the gates,
then revalidates administration, exact merge `HEAD`, clean nonignored status, and the same
pre-verifier merged path set. That set must also equal the branch-verified candidate set.
See [Verification and recovery](verification-and-recovery.md).

### `orchestrator`

Coordinates persisted state:

1. acquire the in-process mutex and project controller lease, reconcile any pending
   integration publication against the actual integration ref, then recover other
   interrupted tasks once before a `run-once` batch or the complete bounded `run-loop`;
   `serve` separately performs the same startup recovery under the lease;
2. release dependency-satisfied `TODO` tasks to `READY`;
3. select a deterministic ready batch capped by configured parallelism, then atomically
   claim each task before launch;
4. create worktrees and run the successfully claimed candidates concurrently;
5. commit and verify candidates;
6. sort passing candidates by priority and task ID;
7. integrate serially, re-collect/revalidate the actual merged changes, and verify them;
8. write the exact old/new publication intent, compare-and-swap the integration ref, then
   atomically mark the task `DONE`, record acceptance, and delete the intent; if the Git
   command reports an ambiguous error, reread and reconcile the ref immediately;
9. force-remove transient worktrees best-effort and record observed cleanup failures;
10. release newly unblocked tasks;
11. inside `run-loop`, move dependency-safe failures with remaining attempt budget back to
    `READY` and continue within the same controller lease.

An in-process async mutex prevents overlapping execution methods on one `Orchestrator`
instance. After taking it, the scheduler non-blockingly locks the project-local
`.project-ai/runtime/controller.lock`; a simultaneous scheduler in another CLI/server
process fails closed. `run_once` performs recovery and one batch while holding both guards.
`run_loop` acquires them directly, performs recovery once, and holds them across every cycle
of its bounded run. `serve` also takes the OS lease for startup recovery; later API
`run-once` calls use the normal one-batch path. This coarse lease prevents concurrent
dispatch/integration but is not a general transaction protocol for task mutations outside
the scheduler. While a publication is pending, ordinary task save/transition/claim/failure
writers reject its reserved task and generic interrupted-task recovery skips it. Ordinary
`MemoryStore`/inspection opens do not apply recovery transitions.

`run_loop` repeats at most `max_loop_iterations`. After a failed or empty cycle it
automatically applies `FAILED -> READY` to dependency-safe tasks whose attempt count remains
below `max_attempts`, records `task.auto_retry_scheduled`, and continues. It stops on project
completion, no progress or a terminal/non-retryable failure, or the iteration bound. It does
not classify failure causes before retrying and does not plan automatically; the user must
initialize/add/plan tasks first. `run_once` never auto-retries.

Candidate and integration wrappers catch unexpected errors and move active `READY`,
`RUNNING`, or `VERIFY` tasks to `FAILED` with the error. The exception is a `VERIFY` task
reserved by a pending integration publication: it remains active for exact ref recovery
rather than being overwritten by generic failure handling. Terminal `DONE` tasks are not
rewritten merely because supplemental event recording or post-acceptance cleanup failed.

### `api` and `main`

The Clap binary provides the complete walking-skeleton command surface. Axum exposes a
smaller loopback-only API for UI/automation:

| Method | Route | Binding and behavior |
| --- | --- | --- |
| `GET` | `/health` | Unbound; version, fixed root, sandbox setting, and project-contained configured-tool presence |
| `GET` | `/api/state` | SHA-256 binding header required; project memory snapshot and tasks |
| `GET` | `/api/tasks` | SHA-256 binding header required; task collection |
| `POST` | `/api/tasks` | SHA-256 binding header required and `Origin` rejected; create a `TODO` task |
| `POST` | `/api/tasks/{id}/ready` | SHA-256 binding header required and `Origin` rejected; release/retry a task |
| `GET` | `/api/tasks/{id}/verification` | SHA-256 binding header required; latest report or JSON `null` |
| `POST` | `/api/run-once` | SHA-256 binding header required and `Origin` rejected; run one scheduler batch |
| `GET` | `/api/events?after=N&limit=M` | SHA-256 binding header required; monotonic events, limit clamped to 1–1000 |

The server is constructed for one canonical project root. `/health` is the only route that
does not require `X-AgentSwarm-Project-Root`; it reports that bound root. Every `/api/*`
route requires the header to exactly equal `sha256:<64 lowercase hex digits>` derived from
the canonical root's UTF-8 bytes, and every mutating route also rejects an `Origin` header.
The binding confirms rather than selects the project and avoids repeating the raw path in
requests. It is not a secret or authentication: a same-user local process can read the raw
root from `/health`, calculate the binding, and forge it. The client also compares the
health/snapshot root with its selected/bookmarked folder and refuses to display a mismatch.

## SwiftUI boundaries

`AgentSwarmCore` contains shared Codable models, stable six-state board grouping, a
loopback-only `BackendClient`, and security-scoped bookmark persistence. `AgentSwarmApp`
owns display state and views.

The client accepts only plain HTTP URLs whose host is `localhost`, `127.0.0.1`, or `::1`,
uses an ephemeral `URLSession`, and polls every five seconds. Redirects are followed only
when their target independently passes the same no-userinfo loopback HTTP test; another
loopback host or port is allowed. It cannot connect to a remote service by configuration.
Loopback is location restriction, not authentication.

**Run Ready Tasks** sends `POST /api/run-once` with a one-hour request timeout, disables the
button while that request is active, refreshes the snapshot afterward, and surfaces a failed
batch for inspection. This is a real execution trigger, not a preview or approval screen.
The Swift client resolves symlinks and standardizes its selected project, hashes the
canonical UTF-8 path, and sends that binding on every project-data request. It no longer
places the project path in query strings. Selection starts the new security-scoped access
before directory validation/bookmark persistence and retains the previous valid scope until
the replacement is ready. Bookmark restoration refreshes stale data while its temporary
scope is active before the model activates a long-lived scope. Project-generation checks
suppress late verification/run results and errors after a switch or forget; a separate
refresh sequence also prevents an older refresh from replacing a newer snapshot or
connection error. These lifecycle checks do not confer a capability on the separately
launched Rust daemon or authenticate the caller.

When the user opens task detail, the UI loads that task's latest report from the indexed
`/api/tasks/{id}/verification` route. This avoids an event-history window, but exposes only
the newest stored report rather than the complete verification history. Snapshot refresh
invalidates cached verification when that task revision changes or disappears, and run
completion forces a reload for the selected task. Evidence rows use their position within
the immutable report as identity, so repeated kinds, commands, and payloads remain distinct.

## State and integration invariants

- The selected root must own a real `.git` directory that is also the exact Git common
  directory.
- The Brain never owns a mutation or process capability.
- A worker result alone cannot make a task `DONE`.
- Every accepted candidate passes policy/configured gates both before and after integration.
- Candidate work is ordered for integration even when execution was parallel.
- A pending integration publication names one reserved `VERIFY` task and one exact,
  non-identity old/new commit pair before Git CAS.
- A journaled task reaches `DONE` only after the integration head equals its recorded new
  commit; acceptance, the task transition, and journal deletion are one SQLite transaction.
- The user checkout/default branch is never advanced automatically.
- SQLite is canonical for task state; generated task Markdown is not imported as state.
- A bounded loop stops rather than reasoning or retrying forever automatically.

The exact publication invariant is recovered across the recorded SQLite/Git CAS boundary.
Other attempt/runtime invariants remain design intent across crashes and arbitrary external
mutations. Scheduler cycles are cross-process serialized by the controller lease; attempt
limits are enforced both when releasing a failed task and transactionally when claiming it.

## Configuration ownership

`agentswarm.toml` is loaded from the selected project only when it is a regular non-symlink
file. Current field use is explicit:

| Field | Current effect |
| --- | --- |
| `max_parallel_workers` | Batch size and number of concurrent candidate futures |
| `max_loop_iterations` | Hard outer loop bound |
| `strict_sandbox` | Enables macOS Seatbelt wrapping for MCO, verifier, and Git-manager commands |
| `default_branch` | Must be nonempty; not currently used by Git integration |
| `mco_command` | Relative or absolute path, accepted only when `ProjectSandbox` resolves it inside the selected project; used by execution and doctor/health presence reporting |
| `ao_command` | Relative or absolute path, accepted only inside the selected project; doctor/health presence reporting only |
| `worker_provider` | Comma-separated explicit MCO provider list; empty entries are rejected |
| `runtime` | Must be `native`; every other value is rejected because no other runtime is implemented |
| `verification.steps` | Ordered branch/integration gates; kind, command, timeout, and presence of at least one required gate are validated |

All configuration structs deny unknown TOML fields. Zero worker/loop limits, an empty
default branch, empty provider entries, unsupported runtime/kind values, empty verification
commands, zero verification timeouts, and a nonempty all-optional verification list fail
configuration loading rather than silently falling back.

## Known architectural gaps

- Attempt/runtime/worktree/candidate commit data is not a normalized durable model. Recovery
  cannot safely resume an exact attempt; the atomic task claim has no durable owner,
  heartbeat, or attempt lease.
- AO/tmux execution, real Brain providers, project-manager and memory-manager service roles,
  filesystem watching, and provider consensus are not active runtime components.
- A comma-separated MCO provider team shares one task worktree. AgentSwarm does not set
  MCO's internal provider-parallelism limit or parse individual results into an independent
  consensus decision; use one write provider in the walking skeleton.
- Planning and execution are not deterministic once a real model/provider is used. The
  achievable property is deterministic state transitions and stored input/output provenance.
- The API and UI do not cover the full CLI surface, and the API has no authentication.
- The current architecture presumes project-contained tool executables. A normal application
  bundle needs a reviewed way to expose bundled tools to the selected-project sandbox without
  copying a runtime into every project.
- Dedicated process-group cleanup does not prove control over a descendant that deliberately
  creates a new session/process group; CPU, memory, process-count, and disk quotas also remain
  absent.

## Design references and dependencies

MCO and Agent Orchestrator remain separate upstream projects. Their exact versions,
capabilities, license history, and the AO v0.10.3 metadata discrepancy are documented in
[Upstream provenance and licensing](upstream-provenance.md) and [third-party
notices](../NOTICE.md).

The Git mechanics used by the native runtime are defined by the upstream
[git-worktree](https://git-scm.com/docs/git-worktree.html) and
[git-update-ref](https://git-scm.com/docs/git-update-ref.html) manuals. AgentSwarm's
compare-and-swap integration policy is application behavior built on those primitives; the
manuals do not themselves provide an application recovery journal. AgentSwarm supplies that
cross-store protocol in SQLite and still relies on best-effort worktree cleanup.
