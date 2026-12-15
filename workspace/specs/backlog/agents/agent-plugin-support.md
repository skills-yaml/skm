# Agent Plugin Installation

## Status

State: backlog

Primary feature: `agents`

Status rationale: Accepted proposal written on 2026-12-14 at the user's
request. Its planned 0.11.0 reservation cannot be registered while the
applied 0.10.0 release (`skm-global-user-installation`) is still open,
because the ledger allows one open release per component. The user chose a
draft PR with the reservation deferred. `task versions:check` fails on this
branch until 0.10.0 is released and `skm-agent-plugins` is registered.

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
Workspace Toolkit" (`workspace/specs/backlog/developer-tooling/agent_plugin_distribution.md`
in `skills-yaml/workspace`, delivered as a separate PR that should merge
first), defines the publisher side. It ships one toolkit plugin with Agent
Plugins 1.0, Claude, Codex and Gemini manifests. On 2026-12-15 the user
decided that the Registry (`skills-yaml/registry`) hosts and manages plugins:
its companion spec "Manage Agent Plugins In The Registry"
(`docs/specs/backlog/manage-agent-plugins.md`) stores each release as the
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
- An agent listed for a plugin is the plugin's delivery target. For that
  agent, SKM skips links for any skill the plugin provides and reports the
  skip once.
- An explicitly listed agent without plugin support fails validation with
  the supported list. SKM never silently falls back to links for it.

### Installation

- `skm install` resolves the tag to a commit SHA, validates the package
  directory at `path` (see Security), then installs through each agent's native CLI.
  With `--global` it uses user scope. Without `--global` it uses project
  scope, and only for agents where the scope matrix shows native project
  scope. A project install never changes user-global state. Agents without
  native project scope are reported `requires-global`, with a message
  suggesting `--global`, and the command exits nonzero. The lock records the
  scope actually used per agent.
- Pin enforcement per agent: register the marketplace at the pinned ref
  where the CLI supports it (an agent that cannot is refused as
  unsupported for pinned installs; SKM never installs unpinned),
  install Gemini from a local checkout of the exact version directory at the
  pinned SHA unless native tests confirm subdirectory installs, and after every install
  read the native `list --json` (or equivalent) output. If the installed
  version or revision differs from the lock, SKM uninstalls it, reports
  `failed` and exits nonzero.
- SKM resolves each native binary by name, verifies its identity from its
  version output before running it, and reports the agent as not installed
  if the binary is missing or not the expected product. It does not write
  vendor state files directly.
- Native confirmation prompts are passed through to an interactive terminal.
  Without a terminal, SKM reports `manual-action-required` for that agent.
  It never passes `--consent`, `-y`, `--yes` or `--accept-command`.
- Cursor has no CLI install command. SKM registers the marketplace and
  reports the in-app step as `manual-action-required`.
- Global installs reuse the user-owned manifest and home from the 0.10.0
  [global user installation](../../development/configuration/global-user-installation.md)
  contract.

### Lockfile, checks and output

- `skills.lock.yaml` gains plugin entries: name, version, source, resolved
  SHA, and per-agent `{scope, status}`. Status is one of `installed`,
  `manual-action-required`, `requires-global` or `failed`.
- `skm check` verifies each installed entry through native list output and
  fails on a missing, disabled or different-version plugin.
- `skm list` shows plugins alongside skills, following the CLI output rules
  in `DESIGN.md`.
- `skm remove` uninstalls through the native CLI and removes lock entries.
  `skm clean` reports, but does not delete, plugin-provided skills that
  collide with unmanaged links.

## Compatibility and Migration

- Additive manifest field. Manifests without `plugins` behave exactly as
  before.
- Older SKM keeps unknown top-level keys through `SkillsConfig.metadata`
  (`#[serde(flatten)]` in `src/config.rs`). It therefore silently ignores
  `plugins` and installs links for every agent. This limitation is accepted.
  The README documents the minimum SKM version for `plugins`. The lockfile
  also keeps unknown keys (`SkillsLock.metadata` in `src/toolkit.rs`), so the
  guard is the existing schema check, which rejects any value other than
  `schema_version: 1`. When `plugins` is present, SKM writes lockfile
  `schema_version: 2`, which older SKM rejects. Without `plugins` the lock
  stays at schema 1 and byte-identical (A1). Guarding the manifest itself is
  an open question. No workspace toolkit change is required.
- Migrating an agent from links to a plugin: SKM removes its own managed
  links for the plugin's skills for that agent, then installs the plugin. It
  never removes unmanaged links. It reports them as collisions.
- Rollback: repin `version`/`ref` or delete the `plugins` entry, then run
  `skm install`. Links return for agents no longer receiving the plugin.

## Security

- SKM never auto-accepts native consent or marketplace-declared commands
  (see Installation) and refuses plugins that violate the Registry plugin
  content policy (`PLUGIN_STRUCTURE.md`).
- Sources and resolved SHAs are recorded in the lockfile.
- Native CLI invocations use argument vectors, never shell strings, and run
  only after binary identity verification.

## Risks

- Vendor CLIs change quickly. Adapters must tolerate version drift and fail
  closed when list output cannot be parsed.
- Native marketplace clones can lag the pinned ref. Post-install
  verification and rollback catch this, at the cost of a failed install.
- Interactive consent prompts make unattended installs partial
  (`manual-action-required`) by design.

## Affected Areas

- `src/config.rs`, `src/config_editor.rs` (manifest `plugins` field)
- New plugin module, plus `src/installer.rs`, `src/linker.rs` (delivery selection, link skipping)
- `src/remover.rs`, `src/cleaner.rs` (uninstall and collision reporting)
- Lockfile schema and `skm check` / `skm list` (`DESIGN.md` output rules)
- `tests/`, `README.md`, `Taskfile.yml` (new `task test:plugins`)

## Acceptance Criteria

| # | Criterion | Validation evidence |
| --- | --- | --- |
| A1 | A manifest without `plugins` produces byte-identical lockfiles and links compared with the previous release. | Regression test |
| A2 | `plugins` entries validate: exact version, matching `path` and protected tag ref, supported agents, and clear errors otherwise. | Unit tests |
| A3 | `skm install` installs a pinned plugin via native CLIs into Claude Code, Codex, Gemini CLI, Antigravity and Copilot at user scope, and into Claude Code at project scope. Without `--global`, agents lacking project scope report `requires-global`, user state is untouched, and the lock records each scope used. | Fake-runner tests plus isolated native runs, or recorded gaps per missing CLI |
| A4 | Cursor, and any agent without a terminal for consent, reports `manual-action-required` and is never claimed as installed. | Fake-runner tests |
| A5 | For an agent receiving the plugin, SKM creates no links for its skills and removes only its own previously managed links. | Integration test |
| A6 | `skm check` fails on a missing, disabled or version-drifted plugin, and a post-install revision mismatch is rolled back and reported `failed`. | Fake-runner tests plus one native run |
| A7 | SKM refuses plugins that violate the Registry plugin content policy, and unreleased or withdrawn versions. It never passes `--consent`, `-y`, `--yes` or `--accept-command`, and refuses a binary whose identity does not match. | Negative tests |
| A8 | `skm remove` uninstalls via the native CLI and clears lock entries. | Integration test |
| A9 | A lock with `plugins` is written at schema 2, and SKM's existing schema check rejects locks with an unsupported schema version. | Unit tests |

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

1. After 0.10.0 is released, register `skm-agent-plugins` (0.10.0 → 0.11.0),
   resolve the open questions, and add the implementation plan required
   before development.
2. Add the manifest field, validation and lockfile schema 2 (A1, A2, A9).
3. Add the native-runner abstraction with binary identity checks and a fake
   runner, and the Claude and Codex adapters (A3 partial, A6, A7).
4. Add the Gemini, Antigravity and Copilot adapters, plus Cursor and no-TTY
   manual reporting (A3, A4).
5. Add delivery selection and link migration, plus remove and clean (A5, A8).
6. Update the README, and record native-CLI evidence per agent.

## Version Impact

| Component | Impact | Release | Rationale |
| --- | --- | --- | --- |
| skm | minor | skm-agent-plugins | Adds a compatible manifest field and plugin installation; planned 0.11.0 after released 0.10.0, not registrable until skm-global-user-installation is released. |

## Memory Impact

Status: pending

Rationale: Proposal only. On delivery, record the plugin delivery contract
and native-runner decision in project memory, or resolve this to none with a
reason.

## Open Questions

| Question | Default if not answered | Blocks |
| --- | --- | --- |
| Which CLIs can register a marketplace at a tag or SHA, and accept relative subdirectory sources? Shared with the Registry spec (open questions 2–3). | Refuse agents that cannot pin as unsupported | Step 3 native runs |
| Should the manifest carry a schema marker so older SKM fails instead of silently ignoring `plugins`? | No marker; documented minimum version | Step 2 |
| Native CLI only, or also direct file installation when a CLI is missing? | Native CLI only | Step 3 |
| Should project scope be the default for agents that support it? | Yes; `--global` selects user scope | Step 3 |
