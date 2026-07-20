# Security model

> **Status: walking skeleton, not a production security boundary.** The code has useful
> defense-in-depth controls, but the V1 promise that a worker can *never* access user
> data outside one selected project has not been demonstrated in a production-signed,
> notarized, packaged macOS application. Treat workers, prompts, repositories, and
> verification commands as potentially hostile.

## Scope and assets

AgentSwarm is intended to protect:

- user data outside the selected project, especially SSH keys, browser data, other
  repositories, Desktop, Documents, and Downloads;
- project secrets and files that a particular worker does not need;
- the integrity of the selected repository and its accepted task state;
- provider credentials and local model data;
- the SQLite event/task history and verification evidence under `.project-ai/`.

The selected project, its instructions, generated prompts, model responses, and worker
outputs are untrusted input. The user, AgentSwarm executable, local configuration, and
explicitly installed provider/runtime executables are inside the current trust boundary.
That last category is a major dependency risk: AgentSwarm launches third-party programs
with the current user's identity.

## Trust boundaries

```text
untrusted goal/repository text
            |
            v
  AgentSwarm control process  <---- loopback API / SwiftUI client
       |             |
       |             +---- `.project-ai/` SQLite + Markdown
       v
  provider/runtime subprocesses (MCO, AO, agent CLIs)
       |
       v
  selected project worktree ---- verification commands
```

The Brain/worker split is a capability boundary by design, not an OS identity boundary.
A provider that receives a command or filesystem capability can ignore prompt-level role
instructions. Deterministic checks and the OS sandbox must enforce policy.

## Implemented controls

The Rust walking skeleton currently provides these controls:

- `ProjectSandbox` canonicalizes the selected root, requires its path to be valid UTF-8
  without control characters, rejects absolute contract paths and `..`, and rejects an
  already-existing symlink component that resolves outside the root.
- Controller-owned `.project-ai/` paths are separately resolved with a no-symlink-component
  rule. Atomic Markdown writes use no-clobber temporary files; database connections recheck
  the main database plus existing WAL/SHM/journal sidecars, and open the main SQLite file
  with `NOFOLLOW`.
- MCO/AO configuration paths—including absolute paths—must resolve through
  `ProjectSandbox` inside the selected root before doctor/health presence reporting; active
  MCO execution applies the same containment rule.
- `agentswarm.toml` must be a regular non-symlink file; configuration structs reject unknown
  fields rather than silently accepting misspelled controls.
- The Git collector parses NUL-delimited name-status output, includes both detected rename/
  copy paths and untracked files, rejects changed `.gitmodules`/gitlinks, and rejects changed
  absolute, dangling, or worktree-escaping symlinks before committing. On Unix it also
  rejects every changed regular file whose hard-link count exceeds one.
- The selected repository must own a real root `.git` directory that is exactly its resolved
  common Git directory; linked-worktree roots and symlinked Git directories are rejected.
  Git preflight inspects tracked `HEAD` `.gitattributes` blobs and that directory's
  `info/attributes`, rejecting filter/merge-driver and working-tree-encoding assignments.
  Any worker change to a `.gitattributes` file is rejected regardless of contract scope.
- Candidate/integration `.git` markers must canonically resolve to direct records under the
  selected repository's `.git/worktrees`, and each administration record must point back to
  its marker. Candidate `HEAD` must remain on the exact assigned branch.
- The internal Architecture gate always protects `agentswarm.toml`, `.git`,
  `.project-ai/brain`, `.project-ai/index`, `.project-ai/logs`, `.project-ai/runtime`,
  `.project-ai/worktrees`, `.project-ai/agents`, `.project-ai/tasks`, and the managed
  `.project-ai/memory/current-sprint.md`, regardless of a broader worker contract.
  Architecture/decision notes remain contract-writable for the relevant roles.
- After branch commands, verification rechecks worktree administration, the assigned branch,
  exact candidate `HEAD`, and a clean nonignored status. Post-merge verification derives the
  actual previous-integration-to-merge path set, repeats
  contract/symlink/hard-link/submodule policy,
  then rechecks administration, exact merge `HEAD`, clean nonignored status, and that the
  verifier did not alter the merged path set. The merged set must also equal the already
  verified candidate set.
- Worker contracts require a non-empty goal, at least one allowed path, positive time and
  token budgets, and a non-empty expected output.
- Changed paths can be checked against allowed and forbidden prefixes; a forbidden prefix
  wins over an allowed prefix.
- `CommandRunner` rejects a working directory outside the project, clears the inherited
  environment, and creates a fresh UUID scratch tree per invocation containing synthetic
  `HOME`, `TMPDIR`, and `XDG_CACHE_HOME` directories. It uses a fixed minimal `PATH`, closes
  stdin unless input is explicit, and, after spawn, applies one timeout to explicit stdin
  write/shutdown plus waiting for the direct leader. Stdout/stderr are drained concurrently to avoid
  pipe backpressure while retaining at most 128 KiB + 1 byte per stream.
  Extra environment cannot override `HOME`, `TMPDIR`, `XDG_CACHE_HOME`, `PATH`,
  `CARGO_HOME`, or `RUSTUP_HOME`.
- In strict mode on macOS, commands are wrapped with `/usr/bin/sandbox-exec`. The generated
  profile denies by default, permits project and broad system/toolchain reads (including
  `/opt/homebrew`), and permits global file metadata reads. Worker/verifier profiles permit
  writes only to the supplied worktree and that invocation's scratch. The separate
  Git-manager profile permits writes only below `.git`, `.project-ai/worktrees`, and its own
  fresh scratch—not the user's main checkout. Every profile has a controller-created unique name,
  uses no-clobber creation, is outside those child-writable roots, and is removed
  best-effort. Verification and Git deny network; the MCO adapter always requests
  loopback-only networking.
- Spawned commands and Git run as dedicated process groups. After the direct leader exits,
  the runner sends `SIGSTOP` and `SIGKILL` to the group, checks for survivors, and requires
  output pipes to close before accepting a result; failure/timeout cleanup also kills the
  group. A background-descendant canary covers an ordinary child that outlives its leader.
- Commands are represented as executable plus argument vector. Configured command lines
  are tokenized with `shlex`; they are not handed to a shell for expansion.
- Runtime-generated Git names reject task IDs outside a bounded ASCII-safe character set
  instead of silently deleting unsafe characters. Git subprocesses disable prompts, use a
  fixed pager, force fsmonitor off and the global attributes file to `/dev/null`, time out
  after 300 seconds, ignore replacement objects, and are kill-on-drop.
- MCO worker success requires zero process exit and valid JSON with exact `PASS` decision,
  `COMPLETED` terminal state, zero failures, and a success count equal to every configured
  provider. Bounded combined output and the exit code remain stored as untrusted evidence.
- Every project-data API route requires `X-AgentSwarm-Project-Root` to equal
  `sha256:<64 lowercase hex digits>` of the canonical root's UTF-8 bytes; `/health` alone is
  unbound, and mutation routes additionally reject every `Origin` header.
- The Swift client permits only no-userinfo HTTP loopback endpoints and follows a redirect
  only when its target independently remains loopback HTTP. It starts a replacement
  security scope before validating/persisting it, refreshes stale bookmarks while scoped,
  and uses project generations to discard late verification/run responses after a switch or
  forget, plus refresh sequence numbers to discard superseded refresh results.
- Verification evidence and task transitions are persisted for later inspection.
- Before integration CAS, SQLite reserves the `VERIFY` task with one exact old/new commit
  publication intent; leased recovery compares that intent with the actual ref rather than
  guessing across a crash.

These mechanisms reduce risk. They do not establish the full security claim below.

## Threats and present posture

| Threat | Present mitigation | Residual risk |
| --- | --- | --- |
| `../` or absolute-path escape | Relative-path validation | Other file-descriptor and subprocess paths still need end-to-end tests. |
| Symlink escape | Project resolution plus stricter no-symlink controller-owned paths; atomic no-clobber projection temp files; SQLite main-file `NOFOLLOW` and sidecar checks | Check-then-use races remain, especially around sidecars. There is no `openat`-style directory capability API. |
| Hard-link alias mutates a protected file | Strict macOS Seatbelt canary denies linking a protected sibling into the writable worktree; Unix acceptance rejects changed regular files with `nlink > 1` | The post-run check is detection, not prevention, in non-strict mode and has check/use races. It covers changed regular files, not every preexisting alias or non-Unix platform. |
| Worker edits an out-of-scope file | Rename-aware tracked/untracked collection before commit and again from actual integration delta; contract/symlink/hard-link/submodule checks; post-verifier HEAD/clean/path checks; candidate/merge path equivalence | These are acceptance gates, not prevention. Non-UTF-8/case-folding and other hostile Git/filesystem cases need broader tests. |
| Worker reads a forbidden project file | Seatbelt confines project-data content reads to the project | The profile allows reading the *whole* selected project. Contract `forbidden_files` does not restrict reads within it, and global metadata reads remain allowed. |
| Worker reads home-directory secrets | Cleared environment, protected fresh per-command home/cache variables, macOS profile | The packaged app inheritance model and every launch path have not been proven. Other explicitly supplied environment values can still contain credentials. |
| Worker reaches the internet | Strict verifier/Git profiles deny network; strict MCO permits loopback only | Remote provider APIs cannot work through that strict profile. Non-strict/non-macOS execution has no equivalent network confinement. |
| Malicious executable on `PATH` | Short fixed search path | Project-local `tools/node_modules/.bin` is intentionally first and binaries are not signature- or hash-verified at launch. |
| Malicious Git hook/config/attributes | Hooks and global attributes are `/dev/null`; fsmonitor and replacement objects are off; dangerous tracked/local attributes fail preflight; worker attribute changes fail acceptance; Git uses argv, local home, minimal `PATH`, disabled system config, and narrow writes. A hostile-smudge fixture is rejected without mutating its canaries. | Other repository-local configuration and parser/filesystem edge cases remain untrusted; one canary is not exhaustive. Non-macOS strict mode has no OS confinement. |
| Resource exhaustion or lingering descendants | Per-command timeout covers stdin transfer and the direct leader after spawn; stdout/stderr are continuously drained with bounded retained prefixes; the dedicated group is stopped/killed and pipes are finalized; Git has a fixed 300-second limit | There are no CPU, memory, process-count, or disk quotas. A child that deliberately calls `setsid` or otherwise leaves the original process group may evade lifecycle cleanup. Ignored build outputs may persist until worktree cleanup. |
| Concurrent schedulers race task state or integration | In-process mutex plus non-blocking project-local OS controller lease around recovery and one `run-once` batch or the entire bounded `run-loop` | The advisory lock protects cooperating AgentSwarm processes only, is released while a server is idle, and is not a general transaction protocol for arbitrary API/CLI state mutations. |
| Crash or ambiguous command error splits Git publication from SQLite task acceptance | Singleton exact-commit intent written before CAS; journaled task is reserved; immediate/leased recovery completes on the new head, aborts on the old head, and fails closed on any other head | The journal does not inventory or clean worktrees/branches, protect against an external ref writer, or recover any unjournaled attempt/runtime stage. |
| Stolen API project data/control | Loopback-only bind; every project route requires the canonical-root SHA-256 binding, and every mutation rejects `Origin` | `/health` is unbound and reports the raw root. The hash is forgeable by a same-user local process and is not authentication, TLS, or private IPC; local malware can still read data, create/release tasks, or trigger `run-once`. |
| Sensitive evidence at rest | Operational paths are Git-ignored by default | SQLite and the full plaintext `logs/events.jsonl` mirror can contain raw model/command output; there is no encryption, redaction, or retention control. |
| Prompt injection changes project direction | Brain/worker roles and typed contracts | Role separation is application logic. Model output remains untrusted and can be wrong or malicious. |
| False verification result | At least one required configured/detected executable gate, exit codes, captured evidence, and post-verifier mutation checks | A malicious repository can alter its own test tooling. Ignored outputs are not considered dirty, and there is no independent build host or signed verifier. |
| Compromised upstream CLI | Exact npm pins and lockfile integrity | npm metadata and release source still require supply-chain review; subprocesses execute with the user's OS identity. |

## Important limitations

1. **macOS-only enforcement.** When strict mode is requested on a non-macOS target, the
   current command runner does not install an equivalent OS sandbox. It runs the command
   directly with the scrubbed environment.
2. **Seatbelt is not yet a shipped guarantee.** `/usr/bin/sandbox-exec` behavior must be
   validated on every supported macOS version and again inside the signed App Sandbox.
   Security-scoped bookmark propagation to child processes and any long-lived AO/tmux
   runtime is an unresolved go/no-go test.
3. **System reads are necessary and currently broad.** Build tools need system libraries and
   executables. The profile permits content reads under several system/toolchain roots,
   including all of `/opt/homebrew`, plus global file metadata reads. The enforceable goal
   is therefore “no user-data content outside the selected root,” not literally “no file
   access outside the root”; even that narrower claim still needs packaged canary evidence.
4. **Remote models conflict with fully local operation.** A remote DeepSeek, Codex, or
   other API sends prompt/context data across the network. The “entirely local” claim is
   valid only with a local provider and a no-network execution path.
5. **Scopes are prefix-based and coarse.** Worker contract paths are not glob patterns and
   do not express separate read/write/execute permissions. Blank and comma-containing scopes
   are rejected, but an explicit `"."` entry grants the whole selected project to the prefix
   matcher and MCO scope.
6. **Token budgets are contractual metadata.** The walking skeleton validates that a
   positive token budget exists; it cannot reliably force a third-party CLI to stop at that
   exact token count.
7. **No secrets broker exists.** The six reserved execution-policy variables cannot be
   overridden, but giving a provider credentials through another extra-environment variable
   still reintroduces sensitive data into the subprocess boundary and requires an explicit
   policy.
8. **No production-signed or notarized release or independent audit exists.** Unit tests are
   evidence about code paths, not an audit, proof of confinement, or warranty.
9. **Repository Git configuration remains input.** The runtime disables hooks, fsmonitor,
   replacement objects, global attributes, and system/user configuration; rejects
   filter/merge/encoding attributes and worker `.gitattributes` changes; and narrowly
   confines Git writes in strict macOS mode. The hostile-smudge test covers an outside write
   and main-checkout mutation, but other local configuration and parser/filesystem cases
   still need broader adversarial coverage before untrusted repositories are in scope.
10. **The Swift bookmark is not the Rust daemon's capability.** The current app and CLI are
    separate processes connected over HTTP. The app validates that the backend reports the
    same root, but it does not launch the daemon or transfer a security-scoped extension to
    it. The daemon runs with the invoking user's ambient OS identity.
11. **MCO fan-out can multiply authority.** A comma-separated provider list launches more
    than one agent against the same task worktree. The outer worker limit does not cap that
    inner fan-out, and write races/combined permissions are not independently mediated.
12. **Project binding is not caller identity.** Exact matching of the canonical-root SHA-256
    value on every project-data route closes stale/wrong-project request paths without
    sending the raw path each time, and blanket `Origin` rejection closes the ordinary
    browser mutation path. `/health` reports the bound root; the hash is therefore
    computable and forgeable by same-user local processes, so these checks do not establish
    caller authentication or authorization.
13. **Verifier cleanliness intentionally honors ignore rules.** The post-verifier status
    check catches changed tracked/index files and nonignored untracked files, but ignored
    build outputs are allowed. They can consume disk, survive within a verification sequence,
    or influence later commands until worktree cleanup; no quota or independent clean-room
    verifier prevents that.
14. **Aggregate MCO success is not provider identity or consensus.** The adapter checks the
    JSON decision/state and provider counts, but does not prove which configured provider
    produced each success or mediate multiple writers sharing one worktree.
15. **Process-group cleanup is not a process-container boundary.** Concurrent bounded pipe
    drains and stop/kill cleanup prevent ordinary background descendants from holding the
    run open, and the canary covers that case. A malicious executable can try to create a
    new session or process group; the runner does not inventory the whole user process tree
    or prove that such an escape was killed. In strict macOS mode the descendant is intended
    to inherit the same Seatbelt restrictions, but that is not lifecycle control and still
    needs packaged validation; non-strict/non-macOS execution has no equivalent confinement.
16. **Hard-link checks are layered but not universal.** Strict macOS launch policy prevents
    the tested protected-sibling link, and changed Unix regular files with multiple links
    fail acceptance. In non-strict mode an attempted alias may already have affected its
    other inode name before post-run rejection; preexisting aliases and TOCTOU need more
    adversarial coverage.

## Safe operating guidance

- Use a disposable repository with no secrets for evaluation.
- Keep `strict_sandbox = true` and keep the API on `127.0.0.1`. The current MCO path always
  requests loopback-only network access from Seatbelt; there is no operator-facing network
  switch, and remote providers remain incompatible with strict mode. Do not disable strict
  mode as an authentication workaround.
- Keep the `sha256:<hex>` canonical-project binding on every project-data request, but never
  treat it as a bearer token; another local process can obtain the raw path from `/health`
  and compute the same value.
- Review `agentswarm.toml`, worker contracts, provider selection, and verification commands
  before starting a run. Repository-controlled commands execute code.
- Keep allowed paths narrow. Blank and comma-containing scopes fail validation; treat `.` as
  an explicit whole-project grant, not a harmless placeholder. Never place credentials in
  the selected project just because it is sandboxed.
- Inspect task evidence and the Git diff before publishing or merging changes into a user
  branch. `DONE` means the configured gates passed, not that the result is correct or safe.
- Run `doctor`, then independently check the pinned MCO/AO versions and the selected provider
  before dispatch; `doctor` and `/health` only test configured-file presence. Keep the exact
  dependency lockfile under review.

## Required evidence before a production claim

The V1 security success criterion should remain open until all of the following pass:

- a production-signed and notarized App Sandbox build can read/write the user-selected
  project and is denied access to canary files in Home, SSH, browser, Desktop, Documents,
  Downloads, and another repo;
- every worker launch route—including direct processes, MCO, AO, worktrees, and any tmux
  server—passes the same outside-project read/write and no-network canaries;
- path-race tests cover symlink replacement, renames, untracked files, submodules, and Git
  common directories outside the project;
- descendant tests include deliberate new-session/process-group escape attempts, and CPU,
  memory, process, output-rate/volume, and disk limits are enforced;
- the loopback API has an authenticated transport or is replaced by a private IPC channel;
- dependencies and packaged binaries have verified provenance, retained license material,
  reproducible hashes, and a documented update process;
- a third-party security review is complete and its findings are resolved or accepted.

## Primary platform references

- Apple: [Protecting user data with App Sandbox](https://developer.apple.com/documentation/security/protecting-user-data-with-app-sandbox)
- Apple: [Accessing files from the macOS App Sandbox](https://developer.apple.com/documentation/security/accessing-files-from-the-macos-app-sandbox)

These references describe the platform primitives the production design intends to use.
They do not constitute evidence that the current unsigned/unnotarized, separately launched
Rust daemon inherits a security-scoped capability or satisfies the canary tests above.
