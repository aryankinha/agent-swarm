# Third-party notices

AgentSwarm can invoke separately distributed open-source command-line tools. The following
record preserves their provenance; it does not replace the license texts shipped by those
projects. AgentSwarm's own terms are in [LICENSE](LICENSE).

This file focuses on the two orchestration foundations named in the project brief and their
small npm wrapper dependency set. It is not a complete Rust dependency license report.
A release process must generate and verify a full notice/license bundle for every artifact
actually distributed.

## MCO

- Project: MCO
- Package: `@tt-a1i/mco` 0.10.8
- Source: <https://github.com/mco-org/mco/tree/v0.10.8>
- License: MIT, <https://github.com/mco-org/mco/blob/v0.10.8/LICENSE>
- Upstream notice: Copyright (c) 2026 mco maintainers

The npm artifact includes its MIT license. Any distribution that bundles MCO must retain
that copyright and permission notice.

## Agent Orchestrator

- Project: Agent Orchestrator
- Referenced baseline: v0.9.2, <https://github.com/AgentWrapper/agent-orchestrator/tree/v0.9.2>
- Baseline license: MIT,
  <https://github.com/AgentWrapper/agent-orchestrator/blob/v0.9.2/LICENSE>
- Baseline notice: Copyright (c) 2025 Composio, Inc.
- Executable package: `@aoagents/ao` 0.10.3
- Source release: <https://github.com/AgentWrapper/agent-orchestrator/tree/v0.10.3>
- Tagged-source license: Apache License 2.0,
  <https://github.com/AgentWrapper/agent-orchestrator/blob/v0.10.3/LICENSE>
- Tagged-source notice: Copyright 2026 Untrivial

The 0.10.3 npm wrapper and platform manifests label themselves MIT, while the matching
tagged source is Apache-2.0. See `docs/upstream-provenance.md` for the discrepancy. Until it
is clarified, a product that redistributes AO 0.10.3 should preserve the Apache-2.0 license,
copyright, attribution, and modification notices required by that tagged source as well as
the npm metadata record.

## npm transitive packages

MCO 0.10.8 currently brings `@clack/prompts` and `@clack/core` (MIT), `picocolors` (ISC),
and `sisteransi` (MIT). Exact versions, registry URLs, integrity hashes, and declared
licenses are recorded in `tools/package-lock.json`. Redistributors must generate a complete
third-party license bundle from the locked artifacts rather than treating this summary as
the full license text.
