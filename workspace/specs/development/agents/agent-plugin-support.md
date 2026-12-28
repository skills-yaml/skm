# Agent Plugin Installation

## Status

State: development

Primary feature: `agents`

Status rationale: PR #96 merged the fail-closed SKM 0.11.0 plugin implementation into `development` at `bd91194` on 2026-12-20; push CI run `50653448856` and Release Artifacts run `50653448947` passed. The spec stays in development because native delivery is unfinished: `QUALIFIED` is empty, no trusted-executable approval route is wired, and A3 and A6 native qualification is open and must close before done or promotion to `main`. The companion publisher spec merged in Workspace PR #157. Registry plugin publication remains pending. See the [integration record](#integration-record-2026-12-20).

## Problem and Evidence

SKM installs skills only as links into per-agent skill directories. It
supports 16 agents (`SUPPORTED_AGENTS` and `agent_skill_paths` in
`src/linker.rs`) and has no concept of an agent plugin. Six of those agents
now ship a native plugin or extension system, with its own install state,
update path and scope rules. These were observed on 2026-12-14 with the
installed CLIs:

| Agent (SKM id) | Binary | Install command | Native project scope | Pinning |
| --- | --- | --- | --- | --- |
| `claude` | `claude` | `claude plugin install <p>@<mp> --scope …` | Yes (`user\|project\|local`) | Marketplace entry pins ref/SHA |
| `codex` | `codex` | `codex plugin marketplace add`, then `codex plugin add <p>@<mp>` | Not observed | Marketplace entry; `marketplace add` accepts a ref |
| `gemini-cli` | `gemini` | `gemini extensions install <git-url> --ref <ref>` or `<local-path>` | Enable/disable only | Local checkout of the exact version directory at the pinned SHA (Registry subdirectory unconfirmed) |
| `antigravity` | `agy` | `agy plugin install <dir\|p@mp>`; `agy plugin list --json` | Not observed | Marketplace or local directory |
| `copilot` | `copilot` | `copilot plugin marketplace add`, then `copilot plugin install <p>@<mp>` | Not observed | Marketplace entry |
| `cursor` | `cursor-agent` | `cursor-agent plugin marketplace add <git-url>`, then in-app install | Account level | Marketplace repository |

On the researched machine, `agent` on PATH is a different product (Grok),
so binary identity must be verified before execution.

The companion workspace spec, "Multi-Agent Plugin Distribution for the
Workspace Toolkit" (`workspace/specs/development/developer-tooling/agent_plugin_distribution.md`
in `skills-yaml/workspace`, delivered as a separate PR that should merge
first), defines the publisher side. It ships one toolkit plugin with Agent
Plugins 1.0, Claude, Codex and Gemini manifests. On 2026-12-15 the user
decided that the Registry (`skills-yaml/registry`) hosts and manages plugins:
its companion spec "Manage Agent Plugins In The Registry"
(`docs/specs/development/manage-agent-plugins.md`) stores each release as the
immutable directory `plugins/<ns>/<id>/v<version>/`, generates the vendor
marketplace files, tags each release to `main` as
`plugin/<ns>/<id>/v<version>`, and defines the plugin content policy. This spec defines the
installer side. Without it, users must run six different CLIs by hand, and
SKM's own skill links can duplicate plugin skills. The researched machine had
stale toolkit links in `~/.claude/skills`, and Claude Code namespaces plugin
skills (`<plugin>:<skill>`), so both copies would appear.

## Goals

1. Declare plugins in `skills.yaml` and install them into each selected
   plugin-capable agent through that agent's native CLI, at user scope, and
   at project scope where the agent supports it.
2. Enforce the declared pin and record the resolved identity, version,
   revision and per-agent result in `skills.lock.yaml`, so `skm check`
   detects drift.
3. Prevent the same skill from being delivered twice to one agent as both a
   link and a plugin.
4. Keep link-only manifests and behavior unchanged.

## Non-Goals

- Building or publishing plugins (companion workspace spec).
- An SKM-specific plugin catalog. SKM consumes the Registry's generated
  vendor marketplace files and its tagged plugin directories.
- Installing hooks, MCP servers or LSP servers. SKM only installs plugins
  that satisfy the Registry plugin content policy (`PLUGIN_STRUCTURE.md`),
  re-checked locally, unless a later spec widens this.
- Plugin delivery for agents without a declarative plugin system (Pi,
  OpenCode, Cline, Kilo and the remaining SKM agents). They keep links.

## Proposed Behavior

### Manifest contract

An optional top-level `plugins` list in `skills.yaml`:

```yaml
plugins:
  - name: workspace-toolkit
    version: 0.20.0                 # exact pin
    source:
      marketplace: skills-yaml/registry      # Registry vendor marketplace files
      path: plugins/workspace/workspace-toolkit/v0.20.0  # exact version directory
      ref: plugin/workspace/workspace-toolkit/v0.20.0    # protected release tag; SHA in the lock
    agents: [claude, codex, copilot] # optional; defaults to manifest agents with plugin support
```

- `version`, `path` and `ref` are exact and must agree. A moving ref (a
  branch or a missing tag) is rejected, and the resolved SHA must be reachable
  from Registry `main` (released, not only on `develop`). A version listed in
  Registry `WITHDRAWN.yaml` is refused.
- Use the Registry namespace, plugin ID and agent scope to identify an
  installation. Match the declared name to the ID. Reject duplicate targets,
  unknown agents and explicitly selected link-only agents before mutation.
- On first resolution bind the exact release to its commit. On every subsequent
  install and check compare the tag with the recorded SHA before trusting the
  package. A moved or missing tag, withdrawal, unavailable provenance or policy
  failure stops the operation without replacing the pin. Retry after restoring
  the original release or explicitly select another permitted version with
  matching path and ref. Refresh never authorizes a same-version SHA change.

### Scope and native capabilities

Project commands use the project manifest and lock. Global commands use
`~/.skm/skills.yaml` and, for plugin state only, `~/.skm/skills.lock.yaml`.
This extends the [global installation contract](../../done/configuration/global-user-installation.md).
A project command must keep all native changes, including marketplace
registration, project-local. Global commands ignore the current project.
`requires-global` directs the user to declare the plugin in the user manifest
and run `skm install --global`. Never promote a project declaration automatically.

The CLI observations above identify candidates. Enable automatic installation
per tested CLI version and scope only after isolated native tests demonstrate
all of the following capabilities.

| Agent | Candidate user route | Project route |
| --- | --- | --- |
| Claude | Pinned marketplace | Only with isolated registration and project installation |
| Codex, Copilot | Pinned marketplace | Requires global |
| Antigravity | Pinned marketplace or verified directory | Requires global |
| Gemini CLI | Verified directory at the exact SHA | Requires global |
| Cursor | Manual in-app installation | Requires global |

- Prove that the CLI consumes the validated package at the locked SHA and
  subdirectory. A version string or a mutable marketplace alias alone is
  insufficient. Require readback of native identity, enabled state, scope,
  version and revision, or an installed-content digest bound to that revision.
  Verify these after installation and on every check. Refuse unsupported
  automatic routes before registration. Record the tested CLI version, scope,
  commands and readback evidence for each enabled route.
- Evaluate scope first. For Cursor at user scope, provide manual instructions
  and register only if pinning and consent requirements are met. Never claim
  manual completion without independent readback. Missing or untrusted binaries
  fail. When consent needs a terminal and none is available, report
  `manual-action-required` before mutation. Pass interactive prompts through
  and respect refusal. Never supply `--consent`, `-y`, `--yes` or
  `--accept-command` to native tools.
- Return nonzero for any incomplete target, including unsupported, declined,
  manual and scope failures. Report each target in text and JSON. Dry-run and
  JSON previews perform no native mutations or lock writes.

### State, ownership and recovery

Write a schema-2 lock for nonempty plugin declarations or outstanding plugin
state. Retain the ordinary project lock fields. Record the release identity,
source, SHA, provided skill IDs and per-agent requested scope, actual scope
(null before installation), native identifier, ownership, verified evidence
and status. Use `installed`, `manual-action-required`, `requires-global` or
`failed` with a reason. Keep the last verified installation separate from a
failed or pending request. Never overwrite its evidence on a failed repin.

1. Preflight every target before changing delivery. Resolve provided skills
   from the validated package using canonical skill IDs. Group all link
   claimants by physical destination and skill, including dependencies and
   bundle members. If one claimant needs a link and another needs it suppressed
   (for example global Codex and Goose sharing `.agents/skills`), refuse the
   conflicting plan before mutation and name the agents and path. Reject
   overlapping plugin providers and unmanaged collisions. Suppress a shared
   link only when all claimants have verified plugin delivery. Treat connected
   claimants as one transaction. Independent groups may succeed separately.
2. Serialize updates per scope and native destination. Snapshot the manifest,
   lock, link targets and native state. Persist an atomic recovery record
   beside the lock before the first change. Revalidate snapshots before
   mutation and commit. Reject unsafe paths and concurrent substitutions.
   Reuse a matching pre-existing installation as externally owned. Refuse
   conflicting external installs. Claim ownership only for installations
   provably created by this scope. Shared or uncertain ownership forbids
   replacement and uninstall.
3. Keep working links until native verification succeeds for the whole group.
   Then remove only unchanged SKM-managed links and atomically commit the
   lock. On cancellation, drift, write failure or interruption, restore the
   prior links and verified state, compensating only proven SKM mutations.
   Preserve unrelated native settings and registrations. Refuse a repin if
   the adapter cannot restore the prior permitted version. If recovery fails,
   retain the journal, report the affected targets and stop further changes
   until recovery succeeds. Retry interrupted operations by inspecting live
   state before replay. Never reinstall withdrawn content.
4. Reconcile repins, dropped agents and deleted declarations on install,
   including deletion of the last entry. Explicit plugin removal uses the
   same rules. Restore links still required by the remaining manifest. Uninstall
   through the CLI only for the last owner of a verified SKM installation.
   Preserve external plugins and report any resulting link conflict. Clear
   records only after verified removal or safe release of an external reference.
   A failed uninstall retains ownership evidence for retry. Clean only reports
   unmanaged collisions.

`skm check` compares declarations, lock and native evidence read-only. Missing,
disabled, incomplete, unparseable, wrong-scope, stale or unverifiable delivery
fails, including same-version revision drift and unresolved recovery records.
`skm list` shows plugins, scope, status and ownership alongside skills using
the CLI output rules in `DESIGN.md`.

## Compatibility and Migration

With no declarations or outstanding plugin state, preserve link-only behavior
and schema-1 project lock bytes. After final reconciliation restore schema 1
for projects and remove the plugin-only user lock. Preserve unrelated metadata.
All new lock readers and writers must validate schema and kind before mutation,
including ordinary skills, toolkit and maintenance paths. Reject unsupported
schemas and plugin data under schema 1. Treat a missing or damaged ownership
record as unverified. Never infer ownership from a matching name.

Document 0.11.0 as the minimum plugin-aware client. SKM 0.10.0 can ignore
`plugins` via flattened metadata. Its toolkit path rejects schema 2, but the
ordinary installer checks `kind: skills` and can rewrite schema 2 as schema 1.
Its global installer ignores the user lock. Require users to finish plugin
removal and verify restored links with a plugin-aware client before downgrading.
If an older client rewrites the lock, stop on inconsistent plugin metadata,
restore a trusted backup and recheck native state before resuming. Document
the risk of duplicate links when older clients run against plugin manifests.

## Security

- Validate the Registry content policy locally before handing any package to
  a CLI. Require the exact canonical directory inside the verified checkout.
  Reject traversal, escaping links and untrusted marketplace sources.
- Resolve binaries from trusted system installation locations or an explicit
  user-approved absolute path outside project control. Before any execution,
  including version probes, verify canonical path, regular executable type,
  trusted owner and parent permissions or platform ACLs. Reject project-local
  and untrusted writable candidates. Require trusted package provenance,
  publisher signature or a user-approved digest from outside the manifest.
- Check product and supported version only after establishing trust. Bind all
  invocations to the verified executable, rechecking identity on replacement.
  Use argument vectors and reject option-like identifiers. Never invoke a shell,
  accept marketplace commands automatically or edit vendor state files directly.

## Risks

- Vendor CLIs change quickly. Adapters must tolerate version drift and fail
  closed when list output cannot be parsed.
- Native marketplace clones can lag the pinned ref. Post-install
  verification and rollback catch this, at the cost of a failed install.
- Interactive consent prompts make unattended installs partial
  (`manual-action-required`) by design.

## Affected Areas

- `src/config.rs`, `src/config_editor.rs` (manifest `plugins` field)
- Native adapters and recovery journal, `src/main.rs`, `src/toolkit.rs`, plus `src/installer.rs`, `src/linker.rs` (delivery selection, link skipping)
- `src/remover.rs`, `src/cleaner.rs` (uninstall and collision reporting)
- Lockfile schema and `skm check` / `skm list` (`DESIGN.md` output rules)
- `tests/`, `README.md`, `Taskfile.yml` (new `task test:plugins`)

## Acceptance Criteria

| # | Criterion | Validation evidence |
| --- | --- | --- |
| A1 | Link-only project and global behavior matches 0.10.0, including project lock bytes and absence of a user lock. | Golden fixtures |
| A2 | Reject inconsistent identities, duplicate targets, moved tags, missing tags and withdrawals without replacing existing pins. | Unit tests and local Registry fixtures |
| A3 | Exercise every adapter and scope. Enable automatic routes only with native pin and readback evidence. Refuse unverified routes. Project installs requiring global registration leave user state untouched. | Fake matrix and isolated native qualification per enabled route |
| A4 | Cursor manual steps, no terminal, declined consent and mixed results preserve working delivery and report incomplete targets with nonzero exit. | Fake-runner and CLI tests |
| A5 | Preserve links on failure and remove only verified managed links after success. Reject mixed Codex/Goose claims before mutation. Cover unanimous claims, dependencies, overlapping providers and unmanaged collisions. | Filesystem integration tests |
| A6 | Install and check detect disabled, missing, wrong-scope, unparseable and same-version SHA drift. Mismatches restore prior owned state. | Fake runner and native readback fixtures |
| A7 | Reject unsafe packages, path escapes, untrusted binary locations, incorrect provenance, wrong products and executable substitution. Prove an untrusted version probe never runs and consent flags are absent. | Negative tests with sentinel binaries |
| A8 | Reconcile repins, deleted declarations, dropped agents and explicit removal. Preserve external or shared installs, retain failed removals for retry and restore required links. | Ownership and removal integration tests |
| A9 | Validate both lock formats on every command path. Exercise ordinary, toolkit and global downgrade with released 0.10.0 and verify recovery from a rewritten lock. | Isolated released-binary fixtures |
| A10 | Global install, check, list and remove from a project use only user state. Verify project bytes and links, lock location and final cleanup. | Temporary home and project tests |
| A11 | Recover after interruption at native install, link switch, uninstall and lock commit. Test stale snapshots, failed compensation and idempotent retry. | Injected failures and concurrent writers |
| A12 | List and check report pending recovery and partial results without writes. Dry-run and JSON previews preserve both scopes. | CLI output and filesystem snapshots |

## Validation Gates

Changed components first: `task test:plugins` (new), then `task test`,
`task check` (including `versions:check`, `workspace:check` and
`coordination:check`) and `task build`. Affected consumers:
`task test:global-home` for global scope, and `task test:toolkit` plus
`task test:bundle` for link selection. Native-CLI runs (A3, A6) happen only
where the CLI is installed. Missing CLIs are recorded gaps, not passes.
Final verification follows the pinned SDLC in
`workspace/instructions/tech/sdlc.md`.

## Delivery Steps

1. Start development with the decisions below and apply the SKM 0.11.0 reservation.
2. Add the manifest field, validation and both scope locks and schema 2 (A1, A2, A9, A10).
3. Add the native-runner abstraction with binary identity checks and a fake
   runner, and the Claude and Codex adapters (A3 partial, A6, A7).
4. Add the Gemini, Antigravity and Copilot adapters, plus Cursor and no-TTY
   manual reporting (A3, A4).
5. Add delivery selection and link migration, plus remove, clean and recovery (A5, A8, A11, A12).
6. Update the README, and record native-CLI evidence per agent.

## Native CLI Qualification Evidence

Qualification snapshot for SKM 0.11.0 development on Linux x86_64,
2026-12-17. All six executables were discoverable by read-only inspection.
Executable trust prerequisites were unmet, so native probes stopped before
execution and no automatic route qualified under Development Decisions 1–2.

| Agent | Candidate route | Project scope | Observed executable evidence | Qualification result |
| --- | --- | --- | --- | --- |
| Claude | Pinned marketplace | Candidate project-local registration and installation | `~/.local/bin/claude` symlink to version directory `2.1.351`, with a user-owned target of mode `0755` | User and project routes unqualified |
| Codex | Pinned marketplace | `requires-global` | `/usr/local/bin/codex` npm launcher resolving to `/usr/local/lib/node_modules/@openai/codex/bin/codex.js`, root-owned (`0:0`) with target mode `0755` | User route unqualified |
| Gemini CLI | Verified directory | `requires-global` | `/usr/local/bin/gemini` npm launcher resolving to `/usr/local/lib/node_modules/@google/gemini-cli/bundle/gemini.js`, root-owned (`0:0`) with target mode `0755` | User route unqualified |
| Antigravity | Verified directory or pinned marketplace | `requires-global` | `~/.local/bin/agy`, a user-owned executable of mode `0755` | User routes unqualified |
| Copilot | Pinned marketplace | `requires-global` | `/usr/local/bin/copilot` npm launcher resolving to `/usr/local/lib/node_modules/@github/copilot/npm-loader.js`, root-owned (`0:0`) with target mode `0755` | User route unqualified |
| Cursor | Manual in-app installation | `requires-global` | `~/.local/bin/cursor-agent` symlink to version directory `2026.12.15-99da7c2`, with a user-owned target of mode `0755` | User scope remains manual |

### Trust and coverage gaps

- Claude, Antigravity and Cursor were outside the system search locations
  (`/usr/bin`, `/bin`, `/usr/local/bin`) and lacked an externally approved
  executable path and SHA-256 digest. The root-owned Codex, Gemini CLI and
  Copilot launchers also lacked an externally approved SHA-256 provenance digest.
- The version-directory names came from filesystem inspection. Native
  `--version` probes, product identity and CLI versions remain unverified.
- The snapshot established no published qualifying Registry plugin release.
- No native registration, installation, readback or rollback was attempted.
  Real user and project agent state was left untouched.
- Marketplace tag/SHA registration, exact relative version-directory
  resolution and verified-directory consumption remain unproven.
- Scope isolation, release-bound readback, same-version revision drift
  detection, consent handling and rollback remain unverified for all
  candidate automatic routes.
- `QUALIFIED` remains empty. A3 and A6 still require isolated native evidence
  beyond fake-runner coverage. It was still empty at `bd91194` on 2026-12-20.

Repeat qualification when trusted executables and a permitted Registry
release are available. Record the exact CLI version, platform trust
source, scope, invocation arguments, release tag/SHA and directory,
readback evidence, isolation results and verified rollback operations
before enabling any route.

## Integration Record (2026-12-20)

### Integration evidence

- PR #96 (head `462f9a3`) merged into `development` on 2026-12-20 at
  `bd91194bed62133321c043c2179931b9b16658e7`.
- Push CI run `50653448856` passed at that revision: `task check`, `task test`
  and `task build`.
- Release Artifacts run `50653448947` passed at that revision: four platform
  builds and the `development-latest` prerelease. Its Registry documentation
  notification job was skipped.
- As of 2026-12-27 `main` remains at `3a2e359` (SKM 0.10.0). SKM 0.11.0 has no
  main merge and no production publication.

These runs cover `bd91194` only, not later `development` revisions.

### Companion status (2026-12-28)

- The Registry validator, marketplace generator and tag workflow are released
  through Registry `main` (#99, #106 and #109). Tag ruleset 30702315 refuses updates
  and deletions of `plugin/` tags.
- No plugin package is published, so A3 and A6 still have no Registry release to
  qualify against.

### State decision: remain in development

The [pinned SDLC](../../../instructions/standards/workspace-docs/v7.0.0/sdlc.md)
keeps a spec in `development` while implementation, review and final-candidate
verification are active. `AGENTS.md` permits `test` only after the
implementation is integrated. The merge meets the integration condition, but
the implementation is incomplete at `bd91194`:

- `QUALIFIED` in `src/plugin/adapters.rs` is empty, so every automatic route
  reports that it is awaiting qualification. Goal 1, native installation, is
  not delivered.
- The runner refuses an executable without an approved SHA-256 digest, and the
  engine always resolves executables with no approved path or digest. The
  user-approved executable route required under Security is unreachable.
- The adapters describe their product and version formats as fixture contracts
  and their list parsers as synthetic schemas that need verified replacements.
- Delivery Steps 3, 4 and 6 depend on native evidence per route, and
  Development Decisions 1 and 2 keep routes disabled until it exists.

Moving to `test` was rejected because it would present this unfinished source
work as a complete implementation awaiting only verification. The decision
rests on the merged source and this contract, not on a branch name.

### Open review and acceptance

- A3 and A6 are unmet and open. Fake-runner coverage does not satisfy their
  native evidence requirements.
- The other criteria have automated coverage in the CI run above, but no
  per-criterion acceptance result has been recorded.
- The PR #96 description reports independent approval of candidate `5497b3b`.
  The merged head adds `462f9a3`, a security-relevant change to the native
  child `PATH`. No recorded independent review of `462f9a3` was found in the
  GitHub PR reviews or on the local peer board. Obtain one before the spec
  advances.

### Conditions to advance

Move to `test` when both conditions hold:

1. The executable approval route (path and digest from outside the manifest),
   verified product and version probes, verified list parsers, and `QUALIFIED`
   rows per CLI version and scope are implemented, independently reviewed and
   integrated into `development`. Alternatively, a user-approved scope change
   records fail-closed delivery as the final 0.11.0 contract.
2. The review gap for `462f9a3` is closed.

Before `done` or promotion to `main`, A3 and A6 must close with isolated native
evidence, and every other criterion needs a recorded result at the combined
revision.

## Version Impact

| Component | Impact | Release | Rationale |
| --- | --- | --- | --- |
| skm | minor | skm-agent-plugins | Adds plugin installation and a new plugin lock schema under the 0.11.0 reservation applied at development start. |

## Memory Impact

Status: pending

Rationale: Integration at `bd91194` does not settle the durable result. The
native delivery contract, the executable approval route and the A3 and A6
evidence remain unresolved. The inspected host provided no trusted executable
route, and release-bound native readback and rollback remain unverified.
Development Decisions 1–2 retain the fail-closed policy. Reconcile durable
project memory when the final delivery contract and qualification evidence
are available.

## Development Decisions

1. Refuse pinned installs for agents whose pinning is unproven. A marketplace
   route must demonstrate registration at a tag or SHA and resolution of the
   exact relative version directory before SKM enables it. Qualify these
   capabilities with the Registry spec (open questions 2–3).
2. Keep automatic native mutation disabled per CLI version and scope until
   isolated tests prove trusted executable selection, scope isolation, native
   readback bound to the pinned release, and rollback of verified SKM changes.
   Record the platform-specific trust sources and rollback operations for each
   enabled route.
