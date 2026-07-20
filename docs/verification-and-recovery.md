# Verification and recovery

AgentSwarm treats model output as a candidate, not proof. A task can reach `DONE` only
after policy checks, configured commands, an integration check, and the Brain's evidence
decision succeed.

> This is the implemented walking-skeleton flow. Passing it means “the configured evidence
> passed for this candidate.” It does not mean the change is bug-free, secure, architecturally
> correct, or ready to publish.

## Verification flow

```text
MCO subprocess returns
        |
        v
require zero exit + valid MCO PASS / COMPLETED / all-provider JSON
        |
        v
collect NUL-delimited tracked + untracked path set
        |
        v
contract scope check, then system-created candidate commit
        |
        v
transition to VERIFY; repeat scope + protected-control-plane checks
        |
        v
configured branch tests / lint / format / static analysis (ordered, fail-fast)
        |
        v
recheck candidate admin, assigned branch, exact HEAD, and clean status
        |
        v
merge into detached integration worktree
        |
        v
re-collect actual previous-integration-to-merge paths
        |
        v
reapply contract / symlink / hard-link / submodule policy; run configured gates
        |
        v
recheck integration admin, exact HEAD, clean status, and pre-gate path set
        |
        v
require unchanged merged path set == branch-verified candidate set
        |
        v
Brain accepts the combined typed evidence
        |
        v
persist exact old/new integration publication in SQLite
        |
        v
compare-and-swap `refs/heads/agentswarm/integration`
        |
        v
atomically transition to DONE + record acceptance + delete intent
```

The selected project's checked-out branch is not advanced automatically. Accepted work is
published only to the project-local `agentswarm/integration` ref. A human must inspect and
explicitly publish/merge it.

## Internal gates

Every report begins with two internal checks:

1. **Security scope** validates every collected path against the task's allowed and
   forbidden prefixes and revalidates contract paths against the project root.
2. **Architecture boundary** always rejects `agentswarm.toml`, `.git`, `.project-ai/brain`,
   `.project-ai/index`, `.project-ai/logs`, `.project-ai/runtime`,
   `.project-ai/worktrees`, `.project-ai/agents`, `.project-ai/tasks`, and the managed
   `.project-ai/memory/current-sprint.md` projection.

If either internal check fails, configured commands are not run. The report still records
the failed internal evidence and error text.

The architecture check is intentionally deterministic, not a general architecture review.
Its paths are protected independently of the task contract, so even an allowed `.` scope
cannot authorize them. `.project-ai/architecture` and `.project-ai/decisions` are not in
this always-protected set because architecture/documentation roles may update them; normal
contract scope still applies.

Before the candidate commit, the Git collector also keeps both source and destination for
detected renames/copies, rejects changed `.gitmodules` or staged `160000` gitlink entries,
rejects changed absolute, dangling, or worktree-escaping symlinks, and on Unix rejects any
changed regular file with more than one hard link. These are collection and acceptance
controls; they do not turn Git or the filesystem into a capability API.

After merge, these checks are not fed the earlier candidate list by assumption. The runtime
derives a fresh NUL-delimited, rename-aware set from the previous integration commit to the
actual merge commit, validates contract/symlink/hard-link/submodule policy against the merged tree,
runs post-merge gates on that set, and adds failing Security evidence if it differs from the
branch-verified candidate set.

Configured commands are treated as untrusted mutators. After branch gates, the runtime
revalidates the worktree administration link and assigned branch, requires `HEAD` to remain
at the system-created candidate commit, and runs
`git status --porcelain=v1 -z --untracked-files=all --ignore-submodules=none`. After
integration gates it revalidates the detached administration record, exact merge `HEAD`, the
same clean status, and a freshly collected path set equal to the pre-gate merged set.
Failures are recorded respectively as
`internal: post-verification candidate immutability` or `internal: post-verification
integration immutability` Security evidence, and publication is refused.

Git status still honors repository ignore rules. Tracked/index changes and nonignored
untracked files fail the immutability check, but ignored build products do not. Such outputs
can remain between commands in the same verification sequence, consume resources, or affect
later commands until worktree cleanup; there is no disk quota or clean-room rebuild.

## Configured gates

`agentswarm.toml` supplies ordered verification steps:

```toml
[[verification.steps]]
kind = "tests"
command = "cargo test --all-targets"
timeout_seconds = 900
required = true
```

Supported kinds are `tests`, `lint`, `format`, `static_analysis`, `security`, and
`architecture`. An unknown kind is a failing configuration error. Each command runs from
the candidate workspace with the same scrubbed environment and strict macOS command runner
used for workers. An extra environment cannot replace `HOME`, `TMPDIR`, `XDG_CACHE_HOME`,
`PATH`, `CARGO_HOME`, or `RUSTUP_HOME`; such a command is rejected before spawn. A missing
required executable, timeout, spawn error, or non-zero exit is fail-closed and stops the
remaining required sequence.

An explicit nonempty step list must contain at least one `required = true` executable gate;
configuration loading rejects an all-optional list. As defense in depth, the runtime gate
discovery check also fails if it somehow receives no steps or only optional steps. Each
invocation gets a fresh UUID scratch tree for home/tmp/cache. In strict macOS mode its
controller-created Seatbelt profile is unique and outside child-writable roots. Once the
process spawns, its timeout includes any explicit stdin write/shutdown as well as waiting for
the direct leader. Stdout/stderr are drained concurrently while retaining only a bounded
prefix. The original process group is then stopped/killed and its pipes must close before the
result can pass.

An optional step (`required = false`) records its real exit code/output but is marked passed
for the aggregate report. Use optional steps only for diagnostics; they cannot block
acceptance.

If no steps are configured, the orchestrator can detect a minimal set from repository
markers:

| Marker | Detected required gates |
| --- | --- |
| `Cargo.toml` | `cargo test --all-targets`; `cargo clippy --all-targets -- -D warnings`; `cargo fmt --all -- --check` |
| root `Package.swift` | `swift test --disable-sandbox` (`Tests` evidence) |
| `apps/macos/Package.swift` | `swift test --disable-sandbox --package-path apps/macos` (`Tests` evidence) |
| root `package.json` | `npm test` |

If this detection also yields no executable step, the report adds failed `StaticAnalysis`
evidence named `internal: executable verification gate discovery` and acceptance fails
closed. The same internal evidence is used for an all-optional runtime list. The two
internal policy checks and optional diagnostics alone can never produce a passing report.

Detection is deliberately shallow. It cannot infer a project's correct test matrix,
working directories, credentials, services, database setup, secret scanner, or architecture
rules. SwiftPM's own sandbox is disabled for these detected commands to avoid nesting it
inside AgentSwarm's outer macOS Seatbelt profile. That replacement exists only on macOS when
`strict_sandbox = true`; non-strict or non-macOS execution disables SwiftPM's sandbox without
an equivalent OS boundary. A production project should commit an explicit reviewed
configuration.

## MCO worker-result boundary

Before candidate collection, `McoWorkerAdapter` parses stdout as one JSON envelope. A worker
result is successful only when the process exits zero, `decision` is exactly `PASS`,
`terminal_state` is exactly `COMPLETED`, `provider_failure_count` is zero, and
`provider_success_count` equals the number of configured providers. Invalid JSON, a semantic
mismatch, partial provider success, or extra failures stops the candidate before
verification. The bounded combined output and exit code are still persisted as untrusted
worker evidence, subject to the common capture/formatting limit. This checks aggregate
counts, not provider identities or independent consensus, and multiple configured providers
still share one writable worktree.

## Evidence

Each step records:

- kind and exact configured command;
- pass/fail status and process exit code;
- duration in milliseconds;
- combined stdout/stderr: each pipe is drained concurrently while retaining at most
  128 KiB + 1 byte, then combined evidence keeps a valid UTF-8 prefix of at most 128 KiB plus
  a truncation marker;
- task ID and aggregate report status.

Reports are stored in SQLite. `agentswarm task verification <task-id>` and
`GET /api/tasks/{id}/verification` return the latest report (or JSON `null` if none exists),
and SwiftUI task detail uses that indexed route. The Brain port receives the typed report,
not a natural-language claim from the worker. The deterministic Brain accepts only when the
aggregate passed and every evidence item is marked passed.

The SwiftUI cache drops a report when its corresponding task revision changes or disappears,
and a completed **Run Ready Tasks** request forces a reload for the selected task even if the
snapshot is otherwise unchanged. Evidence rows are identified by their index within the
immutable report, so two legitimate rows with identical kind, command, duration, and output
are both rendered rather than colliding.

The database currently stores report output inline, and the complete event table—including
verification and worker-result payloads—is rewritten to plaintext
`.project-ai/logs/events.jsonl`. Large or sensitive model/tool output can therefore enter
both locations; review access, backup, and retention policy before using real secrets.

## Git isolation and integration

`GitWorktreeRuntime` requires:

- the selected directory is the repository top level;
- `.git` at that root is a real directory and the resolved Git common directory is exactly it;
- `HEAD` resolves to an initial commit;
- tracked `HEAD` and local `info/attributes` files do not select a Git filter/merge driver
  or working-tree encoder.

A worker attempt uses `.project-ai/worktrees/<task-id>-<attempt>` and branch
`agentswarm/task/<task-id>/<attempt>`. Runtime task IDs must already be 1–80 ASCII letters,
digits, hyphens, or underscores; an unsafe ID is rejected rather than lossy-normalized into
a potentially colliding branch/path. Git commands use argument vectors, a fresh
per-subprocess project-local scratch home/tmp, a minimal `PATH`, disabled system Git
configuration, disabled terminal prompts, and a fixed
noninteractive pager. Git also ignores replacement objects. Every Git subprocess has a
300-second timeout and kill-on-drop. The collector stages and commits the candidate after
the scope check. It rejects every changed `.gitattributes` file regardless of task scope, as
well as changed `.gitmodules`/gitlinks. On Unix it also rejects any changed regular file with
more than one hard link.

Candidate and integration worktrees are accepted only when the `.git` marker canonically
points to a direct administration record below the selected repository's `.git/worktrees`
and that record points back to the marker. Candidate `HEAD` must name its assigned branch;
integration worktrees are detached. The runtime rechecks these identities before candidate
collection and after the integration merge.

Integration is serialized by the orchestrator's in-process mutex and project-local OS
controller lease. It creates a detached worktree from
`refs/heads/agentswarm/integration` (initially selected-root `HEAD`), creates a no-fast-forward
merge commit, re-collects and verifies that combined tree's actual delta, and advances the
integration ref with Git's old-value compare-and-swap form of `update-ref`. A concurrent ref
change therefore fails rather than silently overwriting another accepted result.

After the Brain accepts the combined evidence but before `update-ref`, SQLite schema v2
stores one durable `integration_publications` row: task ID, exact previous commit, and exact
merged commit. Both commits must be distinct lowercase hexadecimal IDs of the Git-supported
40- or 64-character lengths, the task must be in `VERIFY`, and a mismatched or second intent
fails closed. The row reserves that task against ordinary save, transition, claim, failure,
and generic restart-recovery writes. A reported `update-ref` error is ambiguous because the
subprocess can fail during post-execution pipe/group cleanup after publishing. The
orchestrator immediately rereads the ref: new completes acceptance, old aborts before
ordinary failure handling, and unreadable/third-head results retain the intent and fail
closed. On unambiguous success, one SQLite transaction performs `VERIFY -> DONE`, records
transition and `task.accepted` events, and deletes the exact row. Exact
begin/abort/complete retries are idempotent and do not duplicate acceptance.

Candidate and integration cleanup uses forced Git worktree removal and is best-effort.
Failed/dirty candidates and merge-conflicted integration trees are removal targets, not
preserved indefinitely by default. Cleanup failures visible to the orchestrator produce
`runtime.cleanup_failed` events containing kind, path, reason, and error; lower-level cleanup
failures are also traced. Once `update-ref` succeeds, a failure to remove that integration
worktree does not retroactively make the accepted ref update a failed integration.

## What is not fully verified

The walking skeleton has material gaps:

- Changed-path collection parses NUL-delimited name-status records, retains both detected
  rename/copy sides, includes untracked paths, checks changed symlink targets, and rejects
  changed submodule metadata/gitlinks. It still converts Git path bytes lossily to text and
  lacks dedicated non-UTF-8, case-folding, special-file, and other adversarial path tests;
  no secret-content scan exists.
- Git collector/integration commands disable hooks, fsmonitor, and global attributes, scrub
  user/system configuration, preflight executable/encoding attributes, and use a strict
  macOS profile writable only at `.git`, `.project-ai/worktrees`, and that Git invocation's
  scratch. Unique controller-created profiles are not child-writable. Worker
  changes to `.gitattributes` are rejected. A hostile-smudge canary proves that the unsafe
  repository is rejected without its outside write or main-checkout mutation. A strict
  macOS canary also denies hard-linking a protected project sibling into the writable
  worktree, while Unix acceptance rejects a changed regular file with `nlink > 1`. Other
  repository-local configuration, hard-link races, and hostile parser cases still need
  coverage.
- Stdout/stderr are continuously drained, but only a bounded prefix is retained; evidence
  formatting keeps a UTF-8-safe 128 KiB combined prefix plus a marker. This bounds capture
  memory, not output rate, CPU, disk writes, or total work performed by a noisy process.
- The runner waits for the direct leader, stops/kills its dedicated process group, and
  requires pipe closure; an ordinary background-descendant canary passes. A malicious child
  that deliberately calls `setsid` or otherwise leaves the original group may evade
  lifecycle cleanup. There is no CPU, memory, process-count, or disk quota.
- No objective secret scanner, dependency vulnerability audit, signed artifact verification,
  coverage threshold, or general architecture policy ships by default.
- Repository-provided tests and build scripts can be malicious or incomplete. Green tests
  are evidence from the repository, not an independent authority.
- The deterministic Brain checks only the evidence booleans; it performs no semantic review
  of the patch.

## Failure handling

Worker launch/output failures move `RUNNING -> FAILED`. The current orchestrator moves
branch/integration verification failures and Brain rejection from `VERIFY` to `FAILED`; it
has no normal `VERIFY -> READY` rework edge. Errors remain visible in `last_error`. A retry
uses `FAILED -> READY` and cannot exceed the task attempt limit. `run-once` requires that
retry to be requested explicitly; `run-loop` automatically schedules it for a
dependency-safe failure with remaining attempt budget and records
`task.auto_retry_scheduled`.

Unexpected errors escaping candidate or integration processing are also reconciled into
`FAILED` for active `READY`, `RUNNING`, or `VERIFY` tasks. This closes the common failure
mode where an internal error returned from `run_once` while the task remained apparently
active. A pending integration publication deliberately overrides that generic rule: its
reserved task remains `VERIFY` until exact ref reconciliation. `TODO` and terminal `DONE`
are not illegally rewritten.

Candidate and integration worktree cleanup is still best-effort rather than durably
reconciled. The runtime force-removes dirty/conflicted worktrees when the relevant error path
runs, but a crash or cleanup failure can still leave a directory or branch. Never delete it
blindly: first compare it with the task record, `runtime.cleanup_failed` events, and Git
worktree list.

## Restart recovery

`MemoryStore::open` does not recover task lifecycles. Instead, `run_once` first takes its
in-process mutex, then a non-blocking OS file lease at
`.project-ai/runtime/controller.lock`, and applies recovery while holding that lease before
one batch. `run_loop` acquires the mutex and lease for its entire bounded run and applies
recovery once before the first cycle. `serve` performs startup recovery under the same
lease; later API `run-once` requests use the normal leased one-batch path.

Recovery reconciles a pending publication before generic task repair. It reads the actual
`refs/heads/agentswarm/integration` head and compares it with the journal's exact pair:

- recorded new head: atomically complete `DONE`, acceptance, and intent deletion;
- recorded old head: atomically abort the intent, then let normal interrupted-task recovery
  return the former `VERIFY` task to `READY` or `FAILED` according to attempt budget;
- missing/unreadable or any third head: fail closed, retaining the intent and reservation for
  diagnosis rather than choosing a state.

After publication reconciliation, other persisted `RUNNING` and `VERIFY` tasks return to
`READY` and record
`Recovered after orchestrator restart` when attempt budget remains; interrupted tasks at
their maximum become `FAILED` with an exhausted-budget reason. Inspection commands may open
the store without resetting live tasks.

A simultaneous execution controller cannot enter a scheduler: non-blocking lease
acquisition fails closed. The lock is released after one `run_once` batch or after the whole
bounded `run_loop`, not between its cycles. This prevents concurrent
scheduling/integration, but does not turn all other task or memory mutations into one
cross-process transaction protocol.

Recovery currently does not:

- reconnect to a live MCO, AO, provider, or tmux process;
- recover a worker's stdout stream or token accounting;
- map surviving worktrees/branches to durable attempt records;
- resume verification from a pinned candidate SHA;
- reconcile or prune cleanup failures and orphaned branches/directories during startup.

The publication journal reconciles only the exact task/old-commit/new-commit CAS boundary. It
does not inventory the candidate or integration worktree path. A crash after intent creation
or ref advancement can therefore still leave a worktree or task branch even when task/ref
state is recovered correctly.

Before retrying after a crash, inspect:

```bash
git worktree list
git branch --list 'agentswarm/*'
git log --oneline --decorate refs/heads/agentswarm/integration
```

Then compare those objects with `agentswarm task list` and the task's verification evidence.
Keep the state until the mismatch is understood. See [Project memory and
Obsidian](memory.md#backup-and-restore) before making a backup or manual repair.

## Repository self-checks

For AgentSwarm itself, the expected development checks are:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
swift build --package-path apps/macos
swift test --package-path apps/macos
```

These checks validate the source-level walking skeleton. A production-signed and notarized
macOS App Sandbox canary, real MCO/AO/provider smoke test, crash-injection suite, and packaged
application test are still required before claiming the V1 security and recovery success
criteria. AO 0.10.3 remains only pinned and presence-reported; it is not the active runtime.
