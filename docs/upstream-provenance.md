# Upstream provenance and licensing

AgentSwarm is an original Rust/Swift walking skeleton that invokes upstream command-line
tools through process adapters. It does not vendor or claim authorship of their source.
The repository pins npm artifacts so integration behavior is reviewable and repeatable.

This document records findings as of **2026-07-19**. It is engineering provenance, not
legal advice.

## Pinned artifacts

| Role | Package | Pin | Lockfile integrity | Upstream |
| --- | --- | --- | --- | --- |
| Multi-provider fan-out/consensus foundation | `@tt-a1i/mco` | `0.10.8` | `sha512-gZR8sTKc9OS1gjMvya/di4VIUjwB2tj+gz44RtpCupGV4CpdsebdzCFzNDn0KVZbFJJjgFxFjTcnJ3TT3jvdkw==` | [mco-org/mco](https://github.com/mco-org/mco) |
| Worker/runtime foundation | `@aoagents/ao` | `0.10.3` | `sha512-La3w8jv2AJV0GoekWzTEav7ZaQnw1xhnZmfwooXwLVGGuX1BV6vCT56P7xzUrfRPFJ+BuGMRuSqyftMVo6JzyQ==` | [AgentWrapper/agent-orchestrator](https://github.com/AgentWrapper/agent-orchestrator) |

The AO wrapper selects a platform package. On macOS arm64 the lockfile pins
`@aoagents/ao-darwin-arm64@0.10.3` with its own integrity hash. Other platform packages are
optional, exact-version dependencies in the same lockfile.

## MCO 0.10.8

Primary sources:

- [v0.10.8 release](https://github.com/mco-org/mco/releases/tag/v0.10.8)
- [v0.10.8 source tree](https://github.com/mco-org/mco/tree/v0.10.8)
- [v0.10.8 license](https://github.com/mco-org/mco/blob/v0.10.8/LICENSE)
- [npm package](https://www.npmjs.com/package/@tt-a1i/mco/v/0.10.8)

The installed package identifies itself as `@tt-a1i/mco` 0.10.8, requires Node.js 18 or
newer plus a Python runtime, and declares the MIT license. Its included `LICENSE` says
`Copyright (c) 2026 mco maintainers`.

The [v0.10.8 release](https://github.com/mco-org/mco/releases/tag/v0.10.8) points to signed
[commit `87cb62b`](https://github.com/mco-org/mco/commit/87cb62b). The release provides the
neutral multi-CLI foundation requested by the bootstrap brief:
explicit provider selection, parallel `run`/`review`, structured output, consensus and
deduplication, dry-run inspection, provider adapters, sessions, and an MCP mode. AgentSwarm
does not inherit those guarantees merely by installing MCO. Its current adapter fixes the
command/mode/scope, applies an outer timeout, and accepts only zero exit plus valid JSON with
exact `PASS`/`COMPLETED`, zero provider failures, and success from every configured provider;
provider identity, permission behavior, and independent consensus still require review.

MCO's own README now recommends its successor Hive for new general-purpose multi-agent use
while keeping MCO available for existing users. AgentSwarm retains the exact 0.10.8 pin
because this project targets and tests that interface, not an unbounded “latest” release.

## Agent Orchestrator 0.9.2 and 0.10.3

Primary sources:

- [v0.9.2 release](https://github.com/AgentWrapper/agent-orchestrator/releases/tag/v0.9.2)
- [v0.9.2 source tree](https://github.com/AgentWrapper/agent-orchestrator/tree/v0.9.2)
- [v0.9.2 license](https://github.com/AgentWrapper/agent-orchestrator/blob/v0.9.2/LICENSE)
- [v0.10.3 release](https://github.com/AgentWrapper/agent-orchestrator/releases/tag/v0.10.3)
- [v0.10.3 source tree](https://github.com/AgentWrapper/agent-orchestrator/tree/v0.10.3)
- [v0.10.3 tagged-source license](https://github.com/AgentWrapper/agent-orchestrator/blob/v0.10.3/LICENSE)
- [npm package](https://www.npmjs.com/package/@aoagents/ao/v/0.10.3)

The bootstrap brief named v0.9.2
([release commit `96ea22a`](https://github.com/AgentWrapper/agent-orchestrator/commit/96ea22a)).
That release is a useful design/reference point for the TypeScript plugin architecture,
tmux/process runtimes, worktree isolation, agent adapters, session lifecycle, and scheduler
behavior. The exact v0.9.2 `LICENSE` is MIT and says `Copyright (c) 2025 Composio, Inc.`

This repository instead pins the current v0.10.3 CLI wrapper. Upstream v0.10.3 is a
substantial evolution: the release is from
[commit `c89414d`](https://github.com/AgentWrapper/agent-orchestrator/commit/c89414d), and
the current project is a Go backend plus desktop UI with worktrees, agent sessions,
terminal/runtime supervision, review feedback, and recovery work. AgentSwarm uses only the
local CLI boundary; it does not import AO's UI, issue tracker workflow, notifications, or
cloud integrations.

### License discrepancy to resolve

There is a material metadata mismatch at v0.10.3:

- the installed `@aoagents/ao@0.10.3` and platform-package manifests declare `MIT`;
- the v0.10.3 tagged repository `LICENSE` and repository page declare Apache License 2.0,
  with `Copyright 2026 Untrivial` in the tagged license;
- the thin npm package's `files` list contains only `bin/`, so it does not install a license
  file alongside the wrapper.

Do not silently pick the more convenient label. Until upstream clarifies which terms cover
the published wrapper and platform binary, preserve both provenance records, treat the
tagged Apache-2.0 obligations as applicable to redistribution of v0.10.3 artifacts, and
obtain a legal/upstream clarification before shipping a bundled product. Installing a
separate executable for local development is a narrower use than copying or modifying its
source, but it does not erase distribution obligations.

Another packaging anomaly is visible locally: the pinned AO binary reports `ao version dev`
rather than `0.10.3`. Package name/version, lockfile integrity, and release artifact should
therefore be recorded together; do not rely on the binary's version string alone.

On the bootstrap machine's macOS arm64 platform, npm selected
`@aoagents/ao-darwin-arm64@0.10.3` with lockfile integrity
`sha512-dUOpPdGbjywHefF8w+oyEeG36ku4QCNzl/3gxO/2538kNKIMykgyvrETDDlxX6+foIYiYj8Hmjb+DYL2EyqY7g==`.

## Reuse boundary

The current safe architectural boundary is subprocess invocation:

- AgentSwarm owns its task model, policy, memory, verification decision, and API.
- MCO/AO remain separately versioned executables.
- Active MCO inputs and outputs cross a typed subprocess adapter boundary and are treated as
  untrusted.
- AO does not currently cross an invoked adapter boundary: it is pinned, file-presence
  reported, and has a project-local environment helper, but the scheduler never launches it.
- No upstream UI or cloud workflow is copied.
- Upstream global configuration must not become AgentSwarm's source of truth.

If upstream source is copied, patched, statically linked, or bundled later, repeat the
license audit for the exact commit and all transitive components, retain required license
and notice text, mark modifications where Apache-2.0 requires it, and update `NOTICE.md`.

## Reproducing the check

From the repository root:

```bash
npm ci --prefix tools
tools/node_modules/.bin/mco --version
tools/node_modules/.bin/ao --version
npm ls --prefix tools --depth=0
```

Expected package pins are MCO 0.10.8 and AO 0.10.3. A different result is a supply-chain or
lockfile change that requires review.
