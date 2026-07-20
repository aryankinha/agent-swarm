# Task lifecycle and worker contract

AgentSwarm exposes exactly six task states. Runtime details and verifier substeps are
evidence, not hidden lifecycle states.

```text
TODO ──> READY ──> RUNNING ──> VERIFY ──> DONE
                      │           │
                      └──────────> FAILED
                                  │
                    READY <───────┘
```

There is no normal `VERIFY -> READY` transition: branch/integration verification failure and
Brain rejection go to `FAILED`, and a retry must follow `FAILED -> READY`. That retry can be
explicit through the CLI/API or automatically scheduled by `run-loop` when dependencies are
complete and attempt budget remains. Restart recovery is an exceptional repair operation
outside the normal transition table; while holding the controller lease it can restore an
interrupted `RUNNING` or `VERIFY` task directly to `READY` when attempt budget remains.
Before that generic repair, a journal-reserved `VERIFY` task is reconciled against the exact
integration ref and is never blindly reset.

## Legal transitions

| From | To | Meaning |
| --- | --- | --- |
| `TODO` | `READY` | The task is eligible to be scheduled. |
| `READY` | `RUNNING` | An atomic claim increments the attempt count, clears the prior error, and records `task.claimed` before launch. |
| `RUNNING` | `VERIFY` | The worker finished and produced a candidate for checking. |
| `RUNNING` | `FAILED` | Launch, timeout, execution, or collection failed. |
| `VERIFY` | `DONE` | Every required configured gate passed, the recorded integration commit is published, and acceptance completes atomically in SQLite. |
| `VERIFY` | `FAILED` | Verification or policy failed. |
| `FAILED` | `READY` | An explicit retry or bounded-loop auto-retry was approved within the attempt limit. |

Every other transition is rejected. In particular, `RUNNING` cannot jump to `DONE`, and a
completed task cannot silently re-enter execution.

## Task shape

A task contains:

- stable UUID, title, worker specialization, priority, and timestamps;
- zero or more task-ID dependencies;
- visible status;
- attempts and `max_attempts` (new tasks default to a value of two);
- the worker contract;
- the last visible error, if any.

Ready-task selection is deterministic: tasks are loaded by descending priority, then older
`updated_at`, then ID. A `READY` task is returned only when all named dependencies are
`DONE`, up to the configured parallel-worker limit. Selection itself is only a read;
`claim_task` then uses an immediate SQLite transaction and conditional status update so two
controllers cannot both claim the same task. The persisted claim does not identify a durable
attempt owner or provide a heartbeat/resumable lease.

## Worker contract

Each worker receives one typed contract:

```json
{
  "goal": "Implement one focused change",
  "allowed_files": ["src/component", "tests/component"],
  "forbidden_files": ["src/component/secrets"],
  "time_budget_seconds": 900,
  "token_budget": 12000,
  "expected_output": "A tested patch and concise evidence",
  "validation_rules": ["component tests pass"]
}
```

Contract paths are project-relative prefixes, not shell globs. Absolute paths and parent
traversal are invalid. `forbidden_files` overrides `allowed_files`. Empty goals, an empty
`allowed_files` array, blank individual scopes, comma-containing scopes, zero budgets, and
empty expected outputs are rejected. An explicit `"."` scope deliberately means the entire
selected project; use it only after reviewing that broader authority.

The contract is both a prompt boundary and an acceptance policy. Prompt compliance alone
is never evidence. AgentSwarm must inspect all changed paths after execution and reject any
candidate outside the allowed scope or inside a forbidden scope. Independently of task
scope, no worker may create, modify, rename, or delete a `.gitattributes` file; on Unix,
changed regular files with multiple hard links are also rejected. The verifier also always
protects `agentswarm.toml`, `.git`, `.project-ai/brain`, `.project-ai/index`,
`.project-ai/logs`, `.project-ai/runtime`, `.project-ai/worktrees`, `.project-ai/agents`, and
`.project-ai/tasks`, plus managed
`.project-ai/memory/current-sprint.md`.
Architecture and decision notes remain subject to the ordinary task contract rather than
this blanket boundary.

## Worker specializations

V1 recognizes these kinds: backend, frontend, research, documentation, testing,
refactoring, security, DevOps, and architecture. The kind selects a focused role; it does
not grant extra filesystem or command privileges.

## Dispatch and completion

The intended orchestration cycle is:

1. Observe a persisted project snapshot.
2. Ask the Brain for a roadmap or read the existing roadmap.
3. Validate the entire roadmap and dependency DAG, then atomically save its goal, tasks,
   events, and root `TODO -> READY` releases in one SQLite transaction.
4. Select up to `max_parallel_workers` tasks and atomically claim each `READY -> RUNNING`
   before launch.
5. Launch one worker per contract through the configured runtime/provider adapter.
6. Collect output and changed-path evidence.
7. Run branch gates, assert that the verifier left the candidate at the expected `HEAD` on
   its assigned branch with a clean nonignored worktree, then re-collect and revalidate the
   actual merged paths before post-merge gates.
8. After post-merge gates, assert the integration `HEAD`, clean nonignored worktree, and
   pre-verifier merged path set are unchanged; then compare that set with the branch-verified
   candidate set.
9. Persist the exact old/new integration-publication intent, perform Git's old-value CAS,
   then atomically transition to `DONE`, record acceptance, and delete the intent. A reported
   CAS command error triggers an immediate ref reread: new completes, old aborts before
   `FAILED`, and any other result retains the reservation and fails closed.
10. Force-remove transient worktrees best-effort; cleanup is not part of acceptance.
11. Repeat until no useful work remains or `max_loop_iterations` is reached.

The Brain is intended to plan, prioritize, and accept/reject evidence. It must not receive
an edit, shell, or commit capability. Workers execute contracts but must not redefine the
project goal. The current adapter/process separation is a walking-skeleton implementation
of this rule, not a formal capability proof.

## Failure and retry behavior

A failure is visible and preserves its reason. `run-once` leaves it in `FAILED` for explicit
CLI/API retry. The bounded `run-loop` checks failures after a failed or empty cycle and
automatically transitions each dependency-safe task with `attempts < max_attempts` back to
`READY`, recording `task.auto_retry_scheduled`. It continues after those retryable failures
and stops on completion, no progress or a terminal/non-retryable failure, or
`max_loop_iterations`. The current policy does not distinguish transient from deterministic
failure before spending the next attempt.

Expected worker, collection, verification, merge, and Brain rejection paths become
`FAILED`. The outer candidate/integration wrappers also convert unexpected errors for an
active `READY`, `RUNNING`, or `VERIFY` task into `FAILED` with the error in `last_error`, so
an internal error is not left as an apparently live task. A task reserved by a pending
integration publication is the deliberate exception: generic failure handling leaves it in
`VERIFY` for exact ref reconciliation. Errors reported after a task is already `TODO` or
`DONE` are audit events rather than illegal state rewrites.

The persisted `max_attempts` value is checked both before `FAILED -> READY` and inside the
atomic claim transaction. A task at its attempt limit cannot enter `RUNNING`; the claim
fails with a budget-exhausted error instead.

`run_once` acquires the in-process scheduler mutex and project-local OS controller lease,
then explicitly applies restart recovery before its one batch. `run-loop` acquires both
guards for its entire bounded run and applies recovery once before the first cycle. `serve`
performs startup recovery under the same OS lease. Tasks found in `RUNNING` or `VERIFY`
normally return to `READY` with a recovery error when budget remains; an interrupted task
already at `max_attempts` becomes `FAILED` with a visible exhausted-budget reason. A pending
publication is reconciled first: new head completes `DONE`, old head aborts before normal
recovery, and any other head fails closed while reserving the task. Ordinary store/inspection
opens do not apply this rule. See [Memory and
Obsidian](memory.md#restart-recovery) for the important limitations. Simultaneous schedulers
fail closed on the lease, though arbitrary concurrent mutations do not share a general
transaction protocol.

## Walking-skeleton gaps

Before treating this lifecycle as a production workflow, add or prove:

- durable attempt ownership records, heartbeats, and leases that permit safe recovery and
  coordination beyond the existing atomic state claim and coarse controller lease;
- durable attempt-to-worktree/branch/candidate-SHA records and reconciled cleanup;
- non-UTF-8, case-folding, and other adversarial Git/filesystem path edge cases;
- an integration conflict-retry policy and durable worktree cleanup reconciliation beyond
  the exact publication journal;
- containment/cancellation of deliberate new-session process escapes and external-runtime
  reconciliation;
- hard enforcement or measured accounting for token budgets;
- a retry classifier/backoff policy rather than retrying every dependency-safe failure with
  remaining budget;
- semantic project-level acceptance beyond “every persisted task is `DONE`.”
