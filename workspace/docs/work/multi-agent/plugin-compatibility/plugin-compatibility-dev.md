---
schema_version: 1
coordination_id: plugin-compatibility
agent_id: plugin-compatibility-dev
role: implementer
status: complete
base_revision: 9a947fd395c7abd43f941ee2207fd19007a3b3fb
task_ref: detached
branch_authorization: none
updated_at: 2026-12-17T11:37:26Z
scope:
  - tests/fixtures/plugin_compatibility
  - tests/plugin_compatibility.rs
---

# Peer Work Record

## Assignment

Verify link-only compatibility against SKM 0.10.0 for AC-1 and collect
released-client downgrade evidence for part of AC-9.

## Actions

Captured a released 0.10.0 project lock and added CLI integration tests for
byte-for-byte schema-1 round trips, link targets, and global scope isolation.
Both scopes exercise manifests with the plugin field absent and empty.
Ran the released binary against synthetic schema-2 ordinary, toolkit, and
global locks in temporary directories, and recorded the results beside the
golden. The shared `skm-agent-plugins` 0.11.0 reservation is already applied.

## Validation

Verified the golden byte-for-byte against the released binary. The legacy
ordinary install rewrote schema 2 to schema 1 with the opaque plugin marker
retained. Toolkit install and check refused schema 2 before changes. Global
install and check preserved the synthetic user lock and project artifacts.
The aggregate `task test` passed, including both new compatibility tests.
The active base has no plugin-specific selector. `task test:global-home`,
`task test:toolkit`, `task workspace:check`, `task versions:check`, and
`task coordination:check` passed.

## Blockers and Dependencies

The integrated `plugin-start` prerequisite provides the active specification.
AC-9 still requires candidate-wide lock validation and recovery with real
plugin state. The candidate tests run on Unix with temporary symlinks.

## Next Step

Review the exact checkpoint independently, then verify the combined revision.

## Handoff

Memory impact is none because this testing slice verifies the downgrade
contract already recorded in the active spec.

Peer integration contains reviewed source revision `5ac6f8ebc26627bb20c4bac1edf115dd3c859bc6`. The internal integration ref advances only after native gates pass; this is not evidence of test or production release.
