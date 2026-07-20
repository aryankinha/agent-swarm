# Project memory and Obsidian

AgentSwarm keeps each project's operational memory inside that selected project. There is
no shared global vault. Opening a project creates `.project-ai/` and an Obsidian-compatible
Markdown layout.

> The current implementation is a persistence and projection skeleton. It is not yet a
> semantic memory system, a backup system, or automatic proof that work can resume safely.

## Layout

```text
.project-ai/
├── brain/
│   ├── vision.md
│   └── roadmap.md
├── memory/
│   └── current-sprint.md
├── architecture/
│   └── system.md
├── tasks/
│   └── current.md
├── decisions/
│   └── README.md
├── logs/
│   └── events.jsonl
├── index/
│   └── state.sqlite3
├── agents/
│   └── README.md
├── runtime/
│   ├── controller.lock
│   ├── projection.lock
│   ├── profiles/
│   └── scratch/
├── worktrees/
└── .obsidian/
    └── app.json
```

Some runtime files appear only after an operation. `controller.lock` and `projection.lock`
are created on first use; their existence does not mean either lock is held because
ownership is an OS lock associated with an open process. Each command receives a fresh
`.project-ai/runtime/scratch/<namespace>/<UUID>/` for its synthetic home, temporary files,
and cache. On macOS strict-mode launches also use a controller-created unique
`.project-ai/runtime/profiles/<task-id>-<UUID>.sb`; the child cannot write that profile
directory. Scratch trees and profile files are removed best-effort after execution. SQLite
may also create `state.sqlite3-wal`, `state.sqlite3-shm`, and `state.sqlite3-journal`.

## Ownership rules

Avoiding two writable sources of truth is essential:

| Data | Canonical form | Projection or index |
| --- | --- | --- |
| Project goal/vision | `brain/vision.md` | Included in snapshots/FTS5; `project_goal` metadata is a duplicate initialization record |
| Active roadmap state | SQLite `active_goal`, `tasks`, and `events` | Managed `brain/roadmap.md` narrative written best-effort by the Brain layer |
| Architecture and ADRs | Human-readable Markdown | Indexed in SQLite FTS5 |
| Current sprint | SQLite `tasks` plus `active_goal` metadata (falling back to `project_goal`) | `memory/current-sprint.md`, regenerated with managed/source frontmatter, goal, status, and attempt counts; included in snapshots/FTS5 |
| Task state and contracts | SQLite `tasks` table | `tasks/current.md`, regenerated in deterministic status order |
| Task and system events | SQLite `events` table | The entire table is rewritten as `logs/events.jsonl` during projection synchronization |
| Verification results | SQLite `verification_runs` table | Latest report returned through the task-specific CLI/API lookup |
| Pending integration publication | SQLite singleton `integration_publications` row containing task ID and exact old/new commits | Started/aborted/accepted events; no editable Markdown authority |
| Markdown search metadata | SQLite `memory_documents` and `memory_fts` | Rebuilt from Markdown files |

Do not hand-edit `brain/roadmap.md`, `tasks/current.md`, `memory/current-sprint.md`, or other
files with `managed: true` frontmatter. They are generated views and can be overwritten. SQLite task
JSON and goal metadata are authoritative; the current walking skeleton cannot reconstruct
tasks or an active roadmap from those Markdown projections. Brain roadmap creation stores
its goal in `active_goal`; project initialization stores the fallback `project_goal`.

If `brain/vision.md` is edited manually, the `project_goal` metadata value is not reconciled.
Snapshots and the Obsidian view read the Markdown document, so tooling must not treat the
metadata duplicate as a second editable authority.

## Memory layers

The intended context hierarchy is:

1. **Project vision** — the durable goal in `brain/vision.md`.
2. **Architecture** — constraints and decisions under `architecture/` and `decisions/`.
3. **Current sprint** — a managed near-term projection in `memory/current-sprint.md`, derived
   from SQLite goal/task state.
4. **Task context** — the typed worker contract and only the documents/files required for
   that task.

The hierarchy is a disclosure policy: workers should receive minimum necessary context.
The walking skeleton stores and searches these layers, but provider adapters must still
prove that they do not send broader repository context.

## SQLite schema and indexing

On open, the store enables foreign keys, WAL journaling, and a five-second busy timeout,
then ensures schema version 2 exists:

- `metadata`
- `tasks`
- `events`
- `verification_runs`
- `integration_publications` (at most one row, keyed by the fixed singleton value `1`)
- `memory_documents`
- `memory_fts` (FTS5 virtual table)

Controller-owned paths below `.project-ai/` are resolved component by component and rejected
if any existing component is a symlink, even when that link would remain inside the project.
Before each connection, the store revalidates the database and any existing `-wal`, `-shm`,
or `-journal` sidecar as no-symlink owned paths; the main database is opened with SQLite's
`NOFOLLOW` flag. Atomic Markdown writes similarly reject symlink targets and create
a unique no-clobber temporary file before sync and rename. These checks reduce path
redirection risk but remain check-then-use operations; they are not an `openat`-style
directory capability, and sidecar creation still has race exposure.

Markdown below `.project-ai/` is indexed by relative path and SHA-256 content hash. The
indexer skips symlinks and skips the `index/`, `runtime/`, and `worktrees/` subtrees. Search
uses SQLite FTS5 query syntax; malformed FTS expressions can therefore return an error.

Indexing runs during store open, project initialization, explicit memory operations, and
projection synchronization after task changes. Canonical SQLite mutations commit first;
projection and FTS failures are logged and do not roll back or turn that canonical mutation
into an error. FTS and Markdown views can therefore lag until a later successful repair or
store open. There is no filesystem watcher, embedding/vector index, ranking model, or
automatic reconciliation for arbitrary external Markdown edits.

## Transaction and projection boundaries

Roadmap creation validates the nonempty goal, complete task shapes, unique IDs, dependency
membership, and an acyclic graph before committing. Every input task must begin in `TODO`
with zero attempts and no prior error. One immediate SQLite transaction writes
`active_goal`, every initially `TODO` task, `task.created` events, root `TODO -> READY`
transitions, and `roadmap.created`; any validation, conflict, or database error rolls back the
whole canonical roadmap. The richer `brain/roadmap.md` narrative is a derived file and is not
part of that transaction.

Scheduling uses a separate immediate transaction to claim each task. `claim_task` verifies
the current state and attempt budget, increments `attempts`, clears `last_error`, performs a
conditional `READY -> RUNNING` update, and inserts `task.claimed` before commit. Concurrent
claimers therefore cannot both launch the same task. This is an atomic state claim, not a
durable attempt-owner record, heartbeat, or resumable lease.

Integration publication has its own cross-store protocol. Immediately before Git CAS, an
immediate SQLite transaction inserts the singleton `integration_publications` row and an
`integration.publication_started` event. The row is accepted only for a `VERIFY` task, and
stores distinct `previous_commit` and `merged_commit` values as lowercase 40- or 64-character
hex identifiers. Repeating the exact intent is idempotent; a different tuple fails closed.
While it exists, ordinary save, transition, claim, and failure writers reject that task, and
generic interrupted-task recovery skips it. Completion moves `VERIFY -> DONE`, inserts the
transition and `task.accepted` events, and deletes the exact row in one SQLite transaction.
Exact completion and abort retries are idempotent, without duplicate acceptance events. A
reported Git update error triggers this same head comparison immediately because the command
may have published before a later cleanup/pipe error; the code never infers “not published”
from process error alone.

Derived writers take the blocking OS lock at `.project-ai/runtime/projection.lock`, then
repair the event mirror, task board, current-sprint view, and FTS index as applicable. The
lock serializes cooperating projection writers, but the set of files is not one filesystem
transaction and readers do not acquire it. A successful canonical database commit can thus
be followed by a warning and temporarily stale mirrors; later writes and `MemoryStore::open`
repair those deterministic mirrors from SQLite. The richer `brain/roadmap.md` rationale is
written separately after the roadmap transaction and is not reconstructed by open-time
projection repair; a failed write can leave it stale until another successful plan/write.

## Opening the vault

In Obsidian, choose **Open folder as vault** and select the project's `.project-ai`
directory—not a global memory directory. AgentSwarm creates `.obsidian/app.json` with
unsupported-file visibility enabled. Obsidian workspace-state files are ignored by Git.

Obsidian is an optional view/editor. AgentSwarm does not require Obsidian to operate, and
Obsidian plugins run with their own permissions outside AgentSwarm's worker sandbox. Audit
plugins before enabling them in a sensitive project.

## Restart recovery

`MemoryStore::open` is now lifecycle-inspection-safe: it creates missing directories and
default documents, runs schema creation, takes the projection lock, strictly repairs
generated projections, rewrites the event mirror, and reindexes Markdown, but it does
**not** transition `RUNNING` or `VERIFY` tasks. A repair error fails the open rather than
silently returning a partially synchronized store.
Commands such as task listing, verification lookup, memory search, and `doctor` therefore do
not trigger task recovery merely by opening the store.

Recovery is an explicit orchestrator operation. `run_once` takes its in-process mutex, then
a non-blocking OS file lease at `.project-ai/runtime/controller.lock`, and applies recovery
under that lease before one batch. `run_loop` holds both guards for its entire bounded run
and applies recovery once before its first cycle. `serve` performs startup recovery under
the same OS lease. Later `POST /api/run-once` requests use the normal leased one-batch path.

Recovery first reconciles the singleton publication, if present, against the actual
`refs/heads/agentswarm/integration` head:

- if the head is the recorded new commit, one SQLite transaction moves the reserved task to
  `DONE`, records transition and acceptance evidence, and deletes the intent;
- if the head is the recorded old commit, recovery records an abort, deletes the intent, and
  then applies ordinary interrupted-task recovery to that task;
- if the ref is missing/unreadable or equals neither exact commit, recovery fails closed and
  leaves the journal and `VERIFY` task reserved rather than guessing.

After that reconciliation, the ordinary recovery rule is deliberately simple:

- `RUNNING` and `VERIFY` tasks with attempt budget remaining become `READY`, and
  `last_error` becomes `Recovered after orchestrator restart`;
- interrupted tasks already at `max_attempts` become `FAILED` with an exhausted-budget
  reason instead of being released into an un-runnable ready state;
- the change is persisted as a `task.recovered` event.

This closes the recorded SQLite/Git publication boundary, but it does **not** reconcile a
surviving external process, AO session, tmux session, worktree, candidate commit, or partially
completed verification. A crash before the publication intent or an aborted old-head intent
can therefore duplicate work. Production recovery still needs attempt leases, heartbeats,
pinned candidate SHAs, runtime/worktree reconciliation, and idempotent verifier resume before
this policy is safe for valuable repositories.

Inspection remains recovery-safe, and simultaneous execution controllers now fail closed:
only one process can hold the project lease. The lease is released after one `run_once`
batch or the entire bounded `run_loop`. Atomic task-state claims prevent double dispatch,
but there is still no durable attempt owner/heartbeat/lease or general transaction protocol
for arbitrary concurrent task/memory mutations.

## Backup and restore

There is no built-in backup command. For a consistent manual backup, stop AgentSwarm and
all workers first, then copy the entire `.project-ai/` directory together. Copying only the
Markdown loses canonical task and verification state; copying only `state.sqlite3` while
WAL is active can lose recent transactions.

Restoring `.project-ai/` into a different project root is not a supported migration. Task
contracts and runtime records can refer to repository-relative state that no longer matches.

## Git policy

The repository's default ignore rules exclude volatile or sensitive operational data:

- `.project-ai/index/`
- `.project-ai/logs/*.jsonl`
- `.project-ai/agents/`
- `.project-ai/worktrees/`
- `.project-ai/runtime/`
- Obsidian workspace state

The durable Markdown memory remains trackable by default. Review it for secrets before
committing; local-first does not mean safe to publish.

`logs/events.jsonl` is an atomically rewritten plaintext mirror of every SQLite event, not
an incremental or redacted audit stream. Because mirror repair is post-commit and
best-effort on hot mutation paths, it can lag SQLite until a later repair. Worker result
events and verification events can contain raw command/model output. The path is ignored by
the repository defaults, but still exists on disk and must be protected, retained, and
backed up as sensitive project data.

## Primary storage references

- SQLite: [Write-Ahead Logging](https://sqlite.org/wal.html)
- SQLite: [FTS5 Extension](https://www.sqlite.org/fts5.html)
- Obsidian: [Create a vault](https://obsidian.md/help/vault)

These references explain the underlying formats and user workflow. AgentSwarm's ownership,
projection, backup, and recovery rules above are project-specific and remain the governing
operational contract for `.project-ai/`.
