# Consistent CLI parameters

State: test

## Scope and affected areas

Follow up on [command reconciliation](../../done/skill-lifecycle/command-contract-reconciliation.md).
Align Clap help, search suggestions, install previews and README examples.
Preserve existing commands and aliases. Leave manifest formats unchanged.

## Implementation plan and acceptance criteria

1. Standardize common short options and registry spelling in help and generated commands.
   Verify parser aliases and round-trip generated commands.
2. Reject conflicting filters and missing cleanup selections before startup.
   Verify invalid and valid combinations with parser tests.
3. Ensure toolkit JSON plans stay read-only even with confirmation.
   Test a fixture and check for absent installation artifacts.
4. Document command parameters, scope defaults and preview behavior against help.

## Risks and validation gates

Older scripts may combine contradictory options. Keep compatible aliases and
test valid combinations. Run task workspace:check, task versions:check,
task test:toolkit, task test:registry-format and task test:cache, then independent
review, task check, task test, task build and git diff --check.

## Version Impact

| Component | Impact | Release | Rationale |
| --- | --- | --- | --- |
| skm | minor | skm-agent-plugins | New short options and stricter parsing share applied 0.11.0. |

## Memory Impact

Status: updated
Rationale: Recorded registry spelling and preview guarantees in `workspace/agents/memory/decisions.md` and `workspace/agents/memory/changelog.md`.

## Acceptance evidence

- Clap tree assertions and alias tests cover shared flags. The command contract
  fixture executes generated suggestions for colliding skill and bundle IDs.
- The parser matrix covers conflicting filters, limits and cleanup targets.
- The toolkit fixture checks JSON with and without confirmation and observes
  no lockfile or agent directories.
- Compared visible options across all 36 command paths with the README.
  PR #98 merged the independently reviewed f82c3ac into development at
  040cb66 after CI 52175954636 passed. The merged tree matched the reviewed
  files and passed fresh task check and task test. Main promotion and
  publication remain pending.
