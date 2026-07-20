# Research notes for the local engineering OS

Research date: **2026-07-20**. These notes cover the ten research tasks in the
bootstrap brief and are scoped to the repository's Rust control plane, SwiftUI macOS app,
SQLite/Markdown memory, MCO `0.10.8`, and Agent Orchestrator (AO) `0.10.3` pins.

Terms used below are deliberate:

- **Verified upstream** means behavior documented by the tagged upstream project or an
  official platform manual linked in that section.
- **Current implementation** means behavior present in this repository. It is not a claim
  that an upstream tool guarantees AgentSwarm's policy.
- **V1 decision** is the recommended architecture for this implementation. It still needs
  tests before it can be called a guarantee.
- **Risk** is an unresolved failure mode or validation requirement.

## Conclusions at a glance

| Concern | V1 role | Must not be treated as |
| --- | --- | --- |
| MCO | Explicit multi-provider CLI adapter and read-only review fan-out | Planner, permission boundary, or acceptance authority |
| AO | Lifecycle/workspace/runtime design reference and optional execution adapter | Canonical task store or required cloud workflow |
| Git worktrees | Separate index and working directory for each attempt | Filesystem or process sandbox |
| tmux | Detachable terminal/runtime supervision | Durable state store or security boundary |
| App Sandbox | Outer macOS file and resource boundary for signed processes | Per-task path policy inside an already granted directory |
| SQLite | Canonical operational state, event sequence, and text index | Substitute for the Markdown knowledge source |
| Obsidian | Optional human view/editor over project-local Markdown | Global memory or canonical task-state editor |
| Analyzers and tests | Deterministic evidence gates | Proof that a patch is correct or non-malicious |

The most important separation is: **worktree isolation prevents agents from overwriting the
same checkout; OS sandboxing prevents access outside the granted checkout; verification
decides whether a candidate may be accepted.** All three are required.

## 1. MCO architecture

### Verified upstream

- MCO `0.10.8` is a neutral Python-backed CLI distributed as `@tt-a1i/mco`. Its `run` and
  `review` commands require an explicit provider set, dispatch selected agent CLIs, and can
  return JSON, SARIF, or Markdown.
- Parallel mode has wait-all fan-out. Review mode normalizes and deduplicates findings and
  records which providers detected each finding. Its documented consensus score is a
  heuristic based on provider agreement and confidence; optional synthesis and debate add
  more model calls.
- Provider adapters normalize different CLIs behind common auth-check, command-building,
  and output-normalization hooks. `read_only`, `write`, and `yolo` modes map differently for
  each provider, so the shared mode name does not imply identical underlying enforcement.
- `--dry-run --json` resolves provider selection, risk metadata, policy, and command
  templates without launching agents. MCO also has its own sessions, memory, project/global
  configuration, and ACP command/file handlers.
- The tagged README directs new general-purpose users to Hive while retaining MCO for
  existing multi-CLI users. That is a maintenance signal, not an immediate incompatibility
  with the pinned release.

### Current implementation and V1 decisions

- **Current implementation:** keep MCO behind the `WorkerAdapter` subprocess port and the
  exact `0.10.8` npm lockfile pin. AgentSwarm, not MCO, owns task state, contracts, worker
  limits, worktrees, evidence, and acceptance. The adapter accepts only zero exit plus a
  parsed envelope with exact `PASS`/`COMPLETED`, zero provider failures, and a provider
  success count equal to the configured team; this checks aggregate semantics, not provider
  identities or independent consensus.
- **V1 decision:** invoke a reviewed executable whose resolved absolute path is inside the
  selected project's capability boundary; pass prompts/contracts on stdin; always pass
  providers, execution mode, repository, and allowed target paths explicitly; request
  machine-readable stdout; apply an outer timeout; store bounded output and the exact
  invocation metadata as untrusted evidence.
- Run `doctor` and a dry run before the first real dispatch after install/update. Reject an
  unexpected version, provider, model, execution mode, or resolved command.
- Use **one write-capable provider per worktree**. Multi-provider MCO fan-out is appropriate
  for read-only research/review, or for providers that each receive a separate worktree. Do
  not let several writers race in one checkout and mistake the combined filesystem result
  for consensus.
- Treat MCO consensus as prioritization evidence only. Tests, static checks, scope checks,
  integration verification, and the Brain's typed evidence decision remain mandatory.
- Disable or explicitly relocate MCO's global/project memory, sessions, context files, and
  plugins. AgentSwarm's project-local SQLite/Markdown store is the only system memory.

### Risks and required validation

- Provider CLIs have different approval, auth, filesystem, context-loading, and network
  behavior. MCO normalization is not an OS sandbox, and a provider can still read ambient
  credentials or configuration unless the outer process sandbox prevents it.
- Inner provider fan-out can exceed AgentSwarm's outer worker cap and multiply CPU, token,
  network, and file authority.
- Optional synthesis/debate produces another natural-language opinion, not independent
  proof. Partial provider failure must remain visible rather than being averaged away.
- Schema, command, or risk-metadata drift must fail closed at the adapter boundary. Upgrade
  only after a fixture-based compatibility and license review.

### Primary sources

- [MCO v0.10.8 README](https://github.com/mco-org/mco/blob/v0.10.8/README.md)
- [MCO v0.10.8 release](https://github.com/mco-org/mco/releases/tag/v0.10.8)
- [MCO v0.10.8 npm artifact](https://www.npmjs.com/package/@tt-a1i/mco/v/0.10.8)

## 2. Agent Orchestrator architecture

### Verified upstream

- AO `0.10.3` documents a long-running Go daemon supervising parallel agent sessions.
  Each session has a workspace adapter (Git worktree), runtime adapter (tmux/ConPTY), and
  agent adapter. A local HTTP layer provides REST, SSE, and terminal WebSocket surfaces.
- The daemon stores minimal durable facts in SQLite and derives display status at read
  time. A lifecycle manager is the canonical write path; SCM and runtime observers report
  facts; SQLite change-data-capture fans changes out to clients.
- The documented spawn order is session row, workspace creation, runtime creation, agent
  command execution, then lifecycle update. This is a recoverable workflow, not one atomic
  database transaction.
- Upstream explicitly separates core services from agent, runtime, workspace, SCM, and
  tracker ports. Its reaper guidance also distinguishes a failed probe from proof that a
  session is dead.
- The tagged `0.9.2` tree remains a historical TypeScript/plugin design reference. The
  pinned `0.10.3` line is a materially different Go/desktop architecture, and the npm CLI
  is now described upstream as frozen. Do not combine internals from both versions as if
  they were one stable API.

### Current implementation and V1 decisions

- **Current implementation:** AO is pinned and its configured file presence is reported, but
  the scheduler and health surfaces never invoke or version-check it. `AoCliAdapter`
  currently provides project-local environment paths only; documentation must continue to
  call this an integration seam.
- Reuse the architectural pattern—ports, durable facts, derived views, lifecycle reducer,
  observer/reaper loops—not AO's GitHub issue, PR, notification, telemetry, or desktop UI
  workflows.
- Before activating AO, add a durable AgentSwarm attempt record that maps task ID, attempt,
  worktree, branch, candidate SHA, AO session ID, runtime/socket handle, heartbeat, and
  terminal state. AgentSwarm task state and verification remain canonical.
- Force AO data, run files, sockets, logs, and temporary state under the selected project's
  `.project-ai/runtime/`; reject a launch that resolves to `~/.agent-orchestrator` or another
  global location.
- Reconcile DB facts with AO/tmux/worktree facts on restart. A surviving AO session may be
  reattached; a missing session may be retried only after its candidate/worktree is
  classified. AO status alone can never mark an AgentSwarm task `DONE`.

### Risks and required validation

- A crash between spawn steps can leave a DB row, worktree, tmux session, or agent process
  without its siblings. Every step needs an idempotency key and compensating/reconciliation
  path.
- AO's default external tracker/SCM and current desktop/telemetry features are outside the
  privacy-first V1 scope. They must be disabled, not merely unused by convention.
- A loopback daemon is location-restricted, not authenticated. Do not expose AO or its
  terminal surface beyond private local IPC without a separate security design.
- The npm wrapper's frozen status and the `0.10.3` license metadata discrepancy require an
  explicit update/bundling decision; see `docs/upstream-provenance.md` for the repository's
  existing audit.

### Primary sources

- [AO v0.10.3 architecture](https://github.com/AgentWrapper/agent-orchestrator/blob/v0.10.3/docs/architecture.md)
- [AO v0.10.3 source tree and README](https://github.com/AgentWrapper/agent-orchestrator/tree/v0.10.3)
- [AO v0.10.3 release](https://github.com/AgentWrapper/agent-orchestrator/releases/tag/v0.10.3)
- [AO v0.9.2 historical source tree](https://github.com/AgentWrapper/agent-orchestrator/tree/v0.9.2)

## 3. Git worktrees

### Verified upstream

- A linked worktree has its own working directory, `HEAD`, and index, while sharing the
  repository's object database, most refs, and default repository configuration. Refs under
  `refs/` are generally shared across worktrees.
- Git normally refuses to check out the same branch in more than one worktree. `worktree
  list --porcelain -z` is the stable script-facing inventory format.
- Worktrees have administration data in the common Git directory and must be removed with
  `git worktree remove`; missing directories leave metadata for `prune` or `repair`.
- `git update-ref <ref> <new> <old>` provides an old-value check. It can make a ref advance
  fail when another controller has already changed it; it does not provide a full
  application transaction or recovery journal.

### Current implementation and V1 decisions

- **Current implementation:** one attempt uses branch
  `agentswarm/task/<task-id>/<attempt>` and project-local worktree
  `.project-ai/worktrees/<task-id>-<attempt>` based on the current integration ref.
- **Current implementation:** dirty candidate and transient integration worktrees are
  force-removed best-effort. Observed orchestrator cleanup failures become
  `runtime.cleanup_failed` events, but there is no durable cleanup inventory or startup
  reconciliation.
- **Current implementation:** before an integration-ref CAS, SQLite schema v2 stores one
  exact task/old-commit/new-commit publication intent. Startup compares the actual ref: the
  new head atomically completes task acceptance and intent deletion, the old head aborts the
  intent before ordinary task recovery, and any third head fails closed. This reconciles the
  cross-store publication decision, not worktree cleanup. A reported Git command error uses
  the same comparison immediately rather than assuming that the CAS did not take effect.
- **Current implementation:** strict macOS Git-manager writes are limited to `.git`,
  `.project-ai/worktrees`, and a fresh per-subprocess scratch tree. Its controller-created
  unique Seatbelt profile is not child-writable. Git preflight rejects tracked/local attributes
  that select filter/merge drivers or working-tree encoders; workers cannot change
  `.gitattributes`; fsmonitor, replacement objects, and global attributes are disabled. A
  hostile smudge-filter fixture is rejected without touching its outside or main-checkout
  canaries; broader repository configuration remains untrusted.
- **Current implementation:** linked-worktree markers and their Git administration
  back-references are validated inside the selected repository, and a candidate's
  administration `HEAD` must match its assigned branch.
- **Current implementation:** Unix changed-file validation rejects regular files with more
  than one hard link. A strict macOS canary also denies creating a hard link from a protected
  project sibling into the writable worktree; non-strict rejection remains post-hoc rather
  than preventive.
- Treat a worktree as **write-collision isolation**, never as security isolation. The worker
  process still needs an OS sandbox rooted at that attempt's worktree.
- Persist the intended branch/base SHA before creation and the actual worktree path/HEAD
  after creation. Use explicit branch/base arguments; do not depend on Git's basename or
  remote-guessing conveniences.
- Collect tracked, untracked, deleted, renamed, mode, symlink, and submodule changes before
  staging. Reject anything outside the contract, then let the system—not the agent—create
  the candidate commit.
- Integrate passing candidates serially into a detached integration worktree, run the full
  verification pipeline on the combined tree, durably record the exact intended ref change,
  and advance `agentswarm/integration` with an old-SHA compare-and-swap. Never advance the
  user's checked-out branch automatically.
- **Current implementation:** after merge, re-collect the actual delta from the previous
  integration commit, reapply contract/symlink/hard-link/submodule policy, and require that
  path set to equal the branch-verified candidate before acceptance.
- On startup, reconcile durable attempts against `worktree list --porcelain -z`, branches,
  and candidate commits before retrying or pruning. Remove only a clean, classified,
  terminal attempt; retain failed evidence until reviewed.

### Risks and required validation

- Shared refs and repository configuration allow cross-worktree interference. The current
  coarse OS controller lease serializes a cooperating one-batch run or complete bounded
  loop, and an immediate SQLite transaction atomically claims `READY` tasks. Durable attempt
  ownership/heartbeats and coordination for mutations outside that lease remain open.
- Worktrees do not prevent reads of the main checkout, sibling worktrees, `.git` objects,
  or user files. They also do not isolate processes, network, ports, caches, or credentials.
- Hard-link aliases can bypass pathname intuitions. The strict macOS canary plus Unix link-
  count rejection cover the tested changed-file path, but preexisting aliases, non-strict
  damage before rejection, non-Unix behavior, and check/use races remain open.
- Repository-local filters, merge drivers, diff drivers, hooks, submodules, and config can
  generally execute or redirect behavior. The current Git-manager path disables hooks,
  rejects filter/merge/encoding attributes, and forbids worker attribute changes; other
  local configuration and hostile parser/filesystem cases still need tests.
- Crashes, forced deletion, large build products, and abandoned branches can leak disk
  space. Reconciliation must precede cleanup; never make `prune --expire now` a blind
  startup action.

### Primary sources

- [Git worktree manual](https://git-scm.com/docs/git-worktree)
- [Git update-ref manual](https://git-scm.com/docs/git-update-ref)
- [Git hooks manual](https://git-scm.com/docs/githooks)

## 4. tmux orchestration

### Verified upstream

- tmux is a server managing persistent sessions, windows, panes, and their child programs.
  Clients communicate with the server over a Unix socket; detaching a client does not stop
  a session.
- `-L` selects an independent named server and stores its socket under `TMUX_TMPDIR`; `-S`
  selects an explicit socket path. By default, tmux reads system and user configuration.
- tmux exposes stable session/window/pane IDs, formatted `list-panes` output,
  `pane_dead_status`, control mode, and hooks/notifications suitable for supervision.
- A single shell-command string is run through a shell. Commands supplied as separate
  arguments to `new-session`, `new-window`, or `split-window` can be executed directly.
  `pipe-pane` also invokes a shell command.

### V1 decisions

- tmux is optional runtime supervision behind the AO/runtime port; the native process
  runner remains a supported fallback. Neither runtime changes the task state machine.
- Create one dedicated tmux server per selected project with a project-local, mode-`0700`
  socket directory, deterministic project-derived socket name, explicit minimal config,
  cleared environment, and no connection to the user's default tmux server.
- Create one session per attempt and persist the socket path, session ID, pane ID, first
  child PID, worktree, start time, and expected command hash in SQLite. Names are labels;
  use stable IDs for control operations.
- Pass the worker executable and arguments separately after `--`; do not build a shell
  command string from task/model input. Avoid `pipe-pane` for primary evidence. Prefer
  control mode or bounded files opened by the trusted runner.
- Keep the pane after exit long enough to collect `pane_dead_status` and final output, but
  require a trusted completion record containing task/attempt identity and exit status.
  Pane existence, silence, or prompt text alone cannot mean success.
- On restart, probe socket, server, session, pane, and child process. Reattach only when all
  identities match the durable attempt. A single failed probe is not proof of death.

### Risks and required validation

- tmux is not a sandbox. A server started outside the worker's OS sandbox can become an
  escape path, and every child inherits the server's environment and authority.
- User/system tmux configuration can run commands, change defaults, or leak environment.
  A shared socket lets another same-user process control sessions unless the surrounding OS
  boundary and socket permissions prevent it.
- The server can outlive the app and SQLite transaction that launched it. Output buffers
  are finite, process trees may outlive panes, and killing a pane is not necessarily killing
  every descendant. Test process-group cleanup and crash recovery.

### Primary sources

- [tmux Getting Started: server, clients, and sessions](https://github.com/tmux/tmux/wiki/Getting-Started)
- [tmux manual](https://man.openbsd.org/tmux.1)

## 5. macOS sandbox APIs

### Verified upstream

- App Sandbox is an entitlement-based macOS access-control boundary. A sandboxed app gains
  user-selected file access through the system open/save panel (Powerbox), and folder access
  normally extends recursively to descendants.
- A security-scoped bookmark can preserve user-granted access across restarts. The process
  must resolve it, handle a stale bookmark, call `startAccessingSecurityScopedResource()`,
  and balance that with `stopAccessingSecurityScopedResource()`.
- Apple documents passing bookmarks between processes. Embedded helper tools intended to
  inherit the app sandbox must be signed and carry the App Sandbox and inheritance
  entitlements; Apple recommends XPC when privilege separation is required.
- App Sandbox inheritance does not make the parent's later dynamic Powerbox grants a
  reliable implicit child API. Explicit bookmark transfer is the documented mechanism to
  convey access needed after launch or across processes.
- `/usr/bin/sandbox-exec` and the public `sandbox.h` profile APIs are deprecated/unsupported
  for new product architecture. They remain useful development defense-in-depth on current
  systems, but Apple directs applications to App Sandbox.

### Current implementation and V1 decisions

- **Current implementation:** the Swift app stores a project bookmark, while the separately
  launched Rust daemon has ambient user authority. The Rust command runner's Seatbelt
  profile is therefore a walking-skeleton control, not a packaged App Sandbox guarantee.
  The app starts a new security scope before validation/persistence, refreshes a stale
  bookmark while scoped, retains the old scope until replacement succeeds, restricts initial
  and redirected HTTP URLs to loopback, suppresses verification/run responses from obsolete
  project generations, and suppresses snapshots from superseded refresh sequences.
- **V1 decision:** ship a production-signed and notarized App Sandbox app plus a signed
  runner helper/XPC boundary.
  The UI/controller resolves the selected-project bookmark; each worker runner receives an
  explicit bookmark or equivalent extension for only its attempt worktree and narrow
  runtime directory.
- Give the app no broad Home, Desktop, Documents, Downloads, browser, SSH, or other-repo
  entitlements. Bundle/sign required helper executables and verify their effective
  entitlements with `codesign` in release tests.
- Keep `sandbox-exec` only as an additional, fail-closed development layer while supported;
  do not make the V1 security claim depend on it. If the signed App Sandbox launch path or
  bookmark propagation fails, do not fall back to an unsandboxed worker.
- App Sandbox scopes OS-visible directories, while the worker contract and Git diff enforce
  allowed/forbidden paths inside the granted worktree. These are separate policies.
- Define the promise precisely as **no user data outside the selected worktree/project**.
  Signed binaries still require read-only access to the app bundle, runtime libraries, and
  narrowly controlled app/runtime containers.

### Risks and go/no-go tests

- A folder grant is broader than a task's file allowlist. Post-hoc diff checks prevent
  acceptance of out-of-scope writes but do not prevent a worker from reading other granted
  project files.
- Toolchains and provider CLIs installed in a user's home directory are incompatible with a
  strict packaged boundary unless copied/bundled through a reviewed supply-chain process.
  Executing user-selected files also has distinct entitlement/signing constraints.
- Bookmark behavior must be tested through every descendant path: app, Rust controller,
  runner, MCO, provider, AO, tmux server, Git, and verifier. A sandboxed UI beside an
  unsandboxed daemon does not satisfy the criterion.
- App Sandbox offers coarse outbound network entitlement, not host-level allowlisting.
  A remote model conflicts with the fully-local claim. V1 should use a local provider and
  deny network, or explicitly narrow and rename the privacy claim.
- Acceptance requires signed-release canaries proving denial of SSH, browser data,
  Desktop, Documents, Downloads, another repository, and network, plus allowed read/write
  behavior in the selected worktree on every supported macOS version.

### Primary sources

- [Apple App Sandbox overview](https://developer.apple.com/documentation/security/app-sandbox)
- [Accessing files from the macOS App Sandbox](https://developer.apple.com/documentation/security/accessing-files-from-the-macos-app-sandbox)
- [Embedding a helper tool in a sandboxed app](https://developer.apple.com/documentation/xcode/embedding-a-helper-tool-in-a-sandboxed-app)
- [App Sandbox entitlement and inheritance reference](https://developer.apple.com/library/archive/documentation/Miscellaneous/Reference/EntitlementKeyReference/Chapters/EnablingAppSandbox.html)

## 6. SQLite indexing

### Verified upstream

- WAL mode permits concurrent readers and one writer on the same host; it does not work on
  a network filesystem and can still return `SQLITE_BUSY`. WAL, SHM, and database files
  form one persistence unit while connections are active.
- Ordinary indexes accelerate selected lookup/order predicates but add write and storage
  cost. Partial indexes can restrict an index to rows matching a `WHERE` predicate.
- FTS5 provides full-text `MATCH` queries, ranking, tokenizers, and `UNINDEXED` metadata
  columns. External-content FTS tables are the application's responsibility to keep
  synchronized; SQLite documents triggers, integrity checks, and `rebuild` for this case.
- Current SQLite guidance recommends `PRAGMA optimize` after schema/index changes and
  periodically for long-lived connections rather than blindly running full `ANALYZE`.

### Current implementation and V1 decisions

- **Current implementation:** `.project-ai/index/state.sqlite3` schema v2 is canonical for
  tasks, events, verification, the singleton integration-publication intent, and current-
  sprint inputs (`active_goal`/`project_goal` plus task state); Markdown is canonical for
  vision and architecture knowledge.
  `memory/current-sprint.md` is a deterministic managed projection, and
  `memory_documents` plus FTS5 index Markdown by path and hash. WAL, foreign keys, and a
  five-second busy timeout are enabled. Controller-owned paths reject every symlink
  component; the main database uses SQLite `NOFOLLOW`, and existing WAL/SHM/journal sidecars
  are revalidated before each connection, though check/use races remain.
- Keep all operational mutations and their event rows in one transaction. Add normalized
  `attempts`, `dependencies`, runtime handles/leases, candidate SHA, and verification-stage
  tables before crash-safe AO/tmux recovery.
- Add indexes from actual query paths, initially a task ready-queue index such as
  `(status, priority DESC, updated_at, id)`, a latest-verification index such as
  `(task_id, created_at DESC, id DESC)`, and attempt/runtime lookup indexes. Confirm with
  `EXPLAIN QUERY PLAN`; do not index every column.
- Keep one local writer discipline with short transactions, a busy timeout, bounded
  retries, and explicit transactions for claims. The current implementation atomically
  claims a task and transactionally stores an entire validated roadmap/DAG. The project-local
  OS controller lease serializes a `run-once` batch or complete bounded `run-loop` across
  processes; WAL and that coarse lock do not make arbitrary concurrent mutations a general
  transaction protocol.
- Keep file path/type/layer fields `UNINDEXED` and index human text with FTS5. Bind query
  parameters, cap result counts, and return malformed FTS syntax as a typed input error.
- Markdown and SQLite cannot share an atomic transaction. Current mutation paths commit
  canonical DB state first, then serialize derived mirror/FTS repair through
  `runtime/projection.lock`. Hot-path projection failures are warnings and can leave mirrors
  stale; a later mutation or strict open-time synchronization repairs them. Retain open-time
  repair and add an explicit FTS integrity/rebuild operation.
- Use numbered, transactional schema migrations and backups that include WAL state. Run
  integrity checks and `PRAGMA optimize` during controlled maintenance, not in every hot
  scheduler loop.

### Risks and required validation

- The current schema version marker is not yet a migration engine. Concurrent open/reindex,
  crash between DB and Markdown writes, and manual Obsidian edits need explicit conflict
  and repair policies.
- Long readers can delay WAL checkpoints; large logs and verifier output can bloat the DB
  and expose secrets in backup. Define retention, output bounds, checkpoint, and redaction
  policy.
- FTS is lexical retrieval, not semantic memory. Search rank is context selection help, not
  truth, recency, authorization, or evidence quality.

### Primary sources

- [SQLite WAL](https://sqlite.org/wal.html)
- [SQLite FTS5](https://sqlite.org/fts5.html)
- [SQLite CREATE INDEX](https://sqlite.org/lang_createindex.html)
- [SQLite PRAGMA optimize](https://sqlite.org/pragma.html#pragma_optimize)

## 7. Obsidian vault structure

### Verified upstream

- An Obsidian vault is a local folder containing Markdown notes and subfolders. Obsidian
  observes external file changes, and a folder can be opened as an existing vault.
- Vault-specific configuration is stored in a root `.obsidian/` folder. Obsidian recommends
  ignoring workspace-layout JSON files in Git because they change frequently.
- Properties are YAML frontmatter at the start of a Markdown file. Obsidian supports both
  Wikilinks and ordinary Markdown links; Markdown links are more interoperable.
- Obsidian warns against nested vaults because links and updates may be ambiguous.

### Current implementation and V1 decisions

- **Current implementation:** open the selected project's `.project-ai/` folder—not a
  global vault—with this stable ownership layout:

  ```text
  .project-ai/
  ├── brain/          # vision and roadmap
  ├── architecture/   # architecture notes
  ├── decisions/      # ADR-style durable decisions
  ├── memory/         # managed current sprint and curated context
  ├── tasks/          # generated task-board projection
  ├── logs/           # local event/log projections
  ├── index/          # SQLite, excluded from Obsidian indexing
  ├── agents/         # local agent records
  ├── runtime/        # volatile process state
  ├── worktrees/      # volatile attempt checkouts
  └── .obsidian/      # vault-local settings
  ```

- Keep task state and verification canonical in SQLite. Mark generated notes with
  `managed: true` and a `source` property; overwrite them deterministically and never import
  hand edits as task transitions.
- Keep vision, architecture, curated memory notes, and ADRs human-editable Markdown. Keep
  `memory/current-sprint.md` a deterministic managed projection of SQLite goal/task state,
  not a second editable source. Use stable relative paths, small typed YAML properties
  (`id`, `type`, `layer`, `status`, `updated_at`, `managed`), ISO-8601 times, and ordinary
  relative Markdown links where interoperability matters.
- Index only durable Markdown. Exclude `.obsidian`, `index`, `runtime`, `worktrees`, large
  logs, secrets, and temporary/hidden files. Hash content so external edits can be
  reconciled without depending only on timestamps.
- Ignore `.obsidian/workspace.json`, `.obsidian/workspaces.json`, caches, and per-user plugin
  state. Commit only minimal shared vault settings after review. Obsidian remains optional;
  AgentSwarm must restart and operate without it.

### Risks and required validation

- If the project root is already an Obsidian vault, opening `.project-ai` creates a nested
  vault. Choose one boundary and document it; V1 chooses `.project-ai` only.
- Community plugins execute with Obsidian's authority, outside the worker sandbox. A local
  vault is not private if Sync, Publish, third-party plugins, or another cloud-backed folder
  is enabled.
- Simultaneous human and generated edits can overwrite each other. Managed projections need
  clear banners and atomic replacement; human-authored notes need conflict detection rather
  than last-writer-wins.
- Markdown committed to Git can disclose prompts, source excerpts, model output, or secrets.
  Local-first does not imply safe-to-publish.

### Primary sources

- [How Obsidian stores data](https://obsidian.md/help/Files%2Band%2Bfolders/How%2BObsidian%2Bstores%2Bdata)
- [Manage vaults](https://obsidian.md/help/Files%2Band%2Bfolders/Manage%2Bvaults)
- [Obsidian properties](https://obsidian.md/help/Editing%2Band%2Bformatting/Properties)
- [Obsidian internal links](https://obsidian.md/help/Linking%2Bnotes%2Band%2Bfiles/Internal%2Blinks)

## 8. Static analysis tools

### Verified upstream

- Rust Clippy runs compiler-backed lint groups; `-D warnings` makes Rust and Clippy
  warnings fail CI. Rustfmt `--check` reports formatting drift without modifying files.
- `cargo audit` checks dependencies against the RustSec advisory database. `cargo-deny`
  lints the dependency graph for policy classes including advisories, bans, licenses, and
  sources. These are dependency/supply-chain checks, not source-code proofs.
- SwiftLint applies SwiftSyntax/SourceKit-backed style and analysis rules. `swift-format
  lint --strict` can fail on formatting warnings; Swift 6 toolchains include `swift format`.
- Tool results depend on toolchain, enabled features/targets, configuration, and advisory
  snapshot. A clean run means only that the selected rules reported no blocking finding.

### Current implementation and V1 decisions

- **Current required Rust gates:**

  ```text
  cargo fmt --all -- --check
  cargo clippy --all-targets -- -D warnings
  cargo test --all-targets
  ```

- **Current auto-detected Swift gate:** `swift test --disable-sandbox` (with the macOS
  package path where needed) records `Tests` evidence. It supplies compiler/test evidence,
  not a dedicated static-analysis stage. Add a pinned
  `swift format lint --strict --recursive` and/or `swiftlint lint --strict` only after the
  exact Xcode/Swift-compatible version and configuration are committed.
- Pin the Rust toolchain to an exact release before claiming deterministic analysis. The
  present `rust-toolchain.toml` selects moving `stable`; identical source can acquire new
  warnings later. Record Rust, Cargo, Xcode, Swift, analyzer, config, and target versions in
  each report.
- Add required `cargo audit`/`cargo deny check` gates with a pinned, periodically refreshed
  advisory/policy input. Offline verification must use a recorded local advisory snapshot;
  an implicit network update breaks privacy and reproducibility.
- Keep formatting check-only in verification. Auto-fix belongs to a worker task and must
  produce a reviewable diff. Run analyzers on all targets/features relevant to shipping,
  not only the default crate target.
- Implement architecture/security invariants as deterministic rules where possible:
  forbidden Brain imports of process/filesystem modules, protected control-plane paths,
  unsafe-code policy, dependency allowlists, secret scanning, and signed binary/hash checks.
  An LLM architecture review may supplement but never replace these gates.
- **Current implementation:** the Architecture gate unconditionally protects `.git` plus
  the Brain, index, logs, runtime, worktrees, agents, tasks, and managed current-sprint paths
  below `.project-ai`; architecture and decision notes remain contract-writable.

### Risks and required validation

- `-D warnings` and broad lint sets can create upgrade noise; every allow needs a scoped,
  documented reason. Baselines must not silently hide new findings.
- Advisory absence is not vulnerability absence; new advisories can make an old lockfile
  fail later. Store the advisory revision with evidence and define update/SLA policy.
- Repository-controlled analyzer configuration, compiler plugins, build scripts, and macros
  execute or influence analysis. Run them in the same secure local execution boundary as
  tests.
- SwiftLint and SwiftSyntax must match the selected Swift/Xcode toolchain. A developer's
  unpinned Homebrew binary is not reproducible release evidence.

### Primary sources

- [Rust Clippy usage](https://doc.rust-lang.org/clippy/usage.html)
- [Rustfmt](https://github.com/rust-lang/rustfmt)
- [RustSec cargo-audit](https://github.com/RustSec/rustsec/tree/main/cargo-audit)
- [cargo-deny](https://embarkstudios.github.io/cargo-deny/)
- [swift-format](https://github.com/swiftlang/swift-format)
- [SwiftLint](https://github.com/realm/SwiftLint)

## 9. Test orchestration

### Verified upstream

- `cargo test` compiles and runs the selected package's unit, integration, binary, and
  documentation test targets according to Cargo options; test-harness options follow `--`.
- `swift test` builds and runs Swift package tests and supports filtering, parallel worker
  counts, code coverage, and xUnit output. Xcode's command-line test flow can emit an
  `.xcresult` bundle with logs, coverage, and result data.
- Test runners execute repository code. A test command is therefore an untrusted execution
  event, not a read-only inspection.

### V1 decisions

- Represent every gate as typed executable, argument vector, working directory, timeout,
  required/optional flag, environment policy, and expected artifact format. Do not pass
  repository/model text through a shell. Preflight executable versions before launch.
- **Current implementation:** explicit steps must include at least one required executable
  gate. If configuration/shallow detection produces no gate or only optional gates, record
  failed `StaticAnalysis` evidence and refuse acceptance; internal path-policy evidence and
  optional diagnostics are not sufficient by themselves. After each gate sequence, exact
  HEAD and clean nonignored status are rechecked; integration also rechecks its path set.
- Use two scopes:

  1. run relevant fast tests and every configured required gate in the candidate worktree;
  2. after serial merge, run the complete required matrix again in the integration
     worktree before advancing the integration ref.

  Targeted tests improve feedback time but cannot alone authorize acceptance.
- Bound nested parallelism. The scheduler's worker count plus Cargo/Swift test threads can
  otherwise oversubscribe the machine. Allocate CPU/memory/process/disk budgets per attempt
  and unique writable build, temp, Home, port, and service namespaces.
- Cache only immutable dependency/artifact inputs across attempts. Keep mutable build
  outputs worktree-specific so one agent cannot make another pass with stale artifacts.
- Record commit SHA, changed paths, exact command/argv, environment-policy hash, toolchain
  versions, start/end time, exit/signal/timeout, bounded stdout/stderr, and structured test
  artifacts. Stream output to a bounded evidence sink rather than buffering without limit.
- **Current implementation:** stdout/stderr are drained concurrently and only a
  128 KiB + 1-byte prefix per pipe is retained; combined evidence keeps a UTF-8-safe
  128 KiB prefix plus a truncation marker. The runner waits for the direct leader, stops/
  kills its original process group, and requires pipe closure before inspection. This bounds
  capture memory and cleans ordinary descendants, not output rate or a deliberate
  new-session escape.
- A retry is diagnostic evidence, not a way to turn red into green. A test that fails and
  then passes is flaky and blocks acceptance until quarantined or explicitly dispositioned.
- Resume from immutable candidate/integration SHAs after a crash. Never infer a passed stage
  merely from an existing build directory or tmux pane.

### Risks and required validation

- Tests can read secrets, use network, fork descendants, hang, exhaust resources, mutate
  files outside expected outputs, or deliberately forge friendly console text. Trust the
  runner's exit/status and OS policy, not log wording.
- Environment-dependent tests need an explicit fixture/service contract. Time, locale,
  randomness, ports, filesystem order, and network must be controlled or recorded.
- Passing branch tests do not cover interaction between parallel candidates, which is why
  integration re-verification is mandatory. Passing integration tests still does not prove
  completeness or semantic correctness.
- Evidence may contain secrets and large crash dumps. Redact known credentials, bound
  storage, and define local retention before backing up `.project-ai`.

### Primary sources

- [Cargo test command](https://doc.rust-lang.org/cargo/commands/cargo-test.html)
- [Swift Package Manager `swift test`](https://docs.swift.org/swiftpm/documentation/packagemanagerdocs/swifttest/)
- [Apple: running tests and interpreting results](https://developer.apple.com/documentation/xcode/running-tests-and-interpreting-results)
- [Apple Swift Testing](https://developer.apple.com/documentation/testing)

## 10. Secure local execution

### Verified upstream

- Rust `std::process::Command` accepts executable and arguments separately; arguments are
  not shell-expanded. It inherits the parent's environment and working directory by
  default, while `env_clear`, explicit environment entries, absolute executables, and an
  explicit working directory remove that ambient behavior.
- Filesystem canonicalization resolves symbolic links. It is useful for validation but is
  not an atomic open operation, so a separate check followed by later path use can race.
- Cargo build scripts run before package compilation, Git hooks run at documented lifecycle
  points, and Swift package plugins are executable code. Building, testing, formatting, or
  invoking Git on an untrusted repository can therefore execute code.
- Apple App Sandbox contains signed processes according to entitlements and dynamic
  user-selected extensions. Git worktrees, tmux, cleared environment variables, and
  post-run diff checks do not provide equivalent prevention.

### V1 execution boundary

```text
signed SwiftUI App Sandbox
        |
        | project security-scoped bookmark
        v
trusted controller / capability broker
        |
        | task contract + attempt-worktree bookmark only
        v
signed per-attempt runner (no network by default)
        |
        +--> MCO/provider or direct worker
        +--> Git commands
        +--> analyzers/tests/verifiers
        +--> optional project-local AO/tmux server
```

- The Brain remains a pure planning/decision port with no process or mutation handles. Only
  the trusted controller creates worktrees, launches runners, collects diffs, integrates,
  and changes durable state.
- The current controller clears inherited process state, creates a fresh UUID home/tmp/cache
  scratch tree per command and refuses extra-environment overrides of `HOME`, `TMPDIR`,
  `XDG_CACHE_HOME`, `PATH`,
  `CARGO_HOME`, and `RUSTUP_HOME`. Other explicit variables remain untrusted inputs.
- It drains stdout/stderr concurrently into bounded prefixes, waits for the direct child,
  stops/kills the dedicated process group, and requires pipe finalization. The same mechanism
  covers Git, with a fixed 300-second limit.
- Resolve and validate the selected project and Git top level before launch; require a real
  root `.git` that is exactly the resolved common directory. Reject absolute/parent-traversal
  paths, external Git dirs, unsafe submodules, and symlink escapes. For sensitive writes,
  move toward directory-file-descriptor-relative, no-follow operations to reduce TOCTOU.
- Launch reviewed absolute binaries with literal argv, a closed/default-denied stdin,
  scrubbed environment, fresh per-command `HOME`/`TMPDIR`/cache/config, fixed locale/timezone,
  and exact working directory. Disable Git hooks, signing, credential helpers, and user/system
  configuration; separately test hostile repository-local configuration.
- The OS policy should allow necessary read-only app/system/toolchain files, read/write only
  the attempt worktree and bounded runtime output, and no other user data. Deny network by
  default. Provider credentials never enter the worker environment in the fully-local V1.
- Apply wall-clock, CPU, memory, process-count, file-size, output, and disk quotas; launch a
  controllable process group; on cancellation/timeout terminate descendants and verify they
  are gone. Persist lifecycle facts and evidence before releasing resources.
- After execution, enumerate the complete Git/filesystem change set and reject contract or
  control-plane violations before staging. This acceptance check remains necessary even
  when preventive sandboxing passes.
- Fail closed when the sandbox, bookmark, code signature, exact tool version, output parser,
  or evidence store is unavailable. There is no production "run unsandboxed anyway" mode.

### Risks and required evidence

- The current unsigned/unnotarized, separately launched Rust CLI has the invoking user's
  ambient OS identity. Environment scrubbing plus deprecated Seatbelt profiles is useful
  defense in depth, but it does not yet satisfy the signed V1 boundary above.
- Dedicated process-group cleanup does not inventory all same-user descendants. A malicious
  child can attempt `setsid` or another process-group escape; CPU, memory, process-count, and
  disk quotas are also absent even though retained command output is bounded.
- A worker may read any file inside its granted directory even if its contract forbids that
  file. Stronger per-file confidentiality requires smaller materialized inputs or a distinct
  per-task filesystem capability, not only diff rejection.
- Remote providers require network and usually credentials. Passing source/context to one
  invalidates an unqualified "entirely local" claim; add explicit user consent, data-flow
  disclosure, and a separately named operating mode if remote models are supported.
- Same-user processes, loopback APIs, tmux sockets, caches, and app-group containers are
  attack surfaces. Prefer authenticated private IPC, narrow socket permissions, and
  project/attempt-specific namespaces.
- Before release, run hostile canaries through **every** launch route for outside-project
  reads/writes, symlink replacement, repository filters/hooks, network, fork bombs, output
  floods, disk exhaustion, timeout cleanup, crash recovery, and concurrent controllers.
  Preserve signed build, entitlement, command, and test evidence for the supported macOS
  matrix.

### Primary sources

- [Rust `std::process::Command`](https://doc.rust-lang.org/std/process/struct.Command.html)
- [Rust filesystem canonicalize](https://doc.rust-lang.org/std/fs/fn.canonicalize.html)
- [Cargo build scripts](https://doc.rust-lang.org/cargo/reference/build-scripts.html)
- [Swift Package Manager documentation](https://docs.swift.org/swiftpm/documentation/packagemanagerdocs/)
- [Git hooks](https://git-scm.com/docs/githooks)
- [Apple: protecting user data with App Sandbox](https://developer.apple.com/documentation/security/protecting-user-data-with-app-sandbox)
- [Apple: accessing sandboxed files](https://developer.apple.com/documentation/security/accessing-files-from-the-macos-app-sandbox)

## Recommended implementation order

1. Normalize durable attempts, claims/leases, runtime handles, candidate SHAs, and migrations
   in SQLite before activating AO or tmux recovery.
2. Harden the implemented Git scope and branch/integration verification against the remaining
   adversarial path, hard-link, repository-configuration, and crash cases.
3. Package the production-signed and notarized App Sandbox runner, transfer attempt-scoped
   bookmarks, and pass the full denial/cancellation/resource canary suite.
4. Keep MCO mutation runs to one writer; add read-only multi-provider review only after inner
   concurrency, provider identity, and evidence parsing are bounded.
5. Activate AO/tmux only after startup reconciliation can prove the identity of every DB
   attempt, worktree, session, pane, process, and candidate commit.
6. Pin analyzer/toolchain/advisory inputs, add supply-chain gates, and retain versioned
   evidence.
7. Add filesystem watching and Obsidian conflict handling last; visual freshness must not
   outrun canonical state and recovery correctness.
