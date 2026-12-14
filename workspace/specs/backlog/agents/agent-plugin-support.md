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

SKM installs skills only as links into per-agent skill directories
(`src/linker.rs`, `agent_skill_paths`, 23 agents). It has no concept of an
agent plugin. Every Tier 1 agent now ships a native plugin or extension
system with its own install state, update path and namespacing. These were
checked against installed CLIs on 2026-12-14:

| Agent (SKM id) | Native install command | Install state |
| --- | --- | --- |
| `claude` | `claude plugin install <p>@<mp> --scope user\|project\|local` | `~/.claude/plugins/installed_plugins.json` |
| `codex` | `codex plugin marketplace add`, then `codex plugin add <p>@<mp>` | `~/.codex/plugins/cache` |
| `gemini-cli` | `gemini extensions install <git-url>` or `link <path>` | Gemini extension directory |
| `antigravity` | `agy plugin install <dir\|p@mp>`, `agy plugin list --json` | `~/.gemini/config/plugins` per vendor docs |
| `copilot` | `copilot plugin marketplace add`, then `copilot plugin install <p>@<mp>` | Copilot user config |
| `cursor` | `agent plugin marketplace add <git-url>`; local folders only per run via `--plugin-dir` | Cursor account |

The companion workspace spec,
[Multi-Agent Plugin Distribution for the Workspace Toolkit](https://github.com/skills-yaml/workspace/blob/main/workspace/specs/backlog/developer-tooling/agent_plugin_distribution.md),
defines the publisher side: one toolkit plugin with Agent Plugins 1.0,
Claude, Codex and Gemini manifests, plus a pinned marketplace catalog. This
spec defines the installer side. Without it, users must run six different
CLIs by hand, and SKM's own skill links can duplicate plugin skills. The
researched machine had stale toolkit links in `~/.claude/skills`, and plugin
skills are namespaced (`<plugin>:<skill>`), so both copies would appear.

## Goals

1. Declare plugins in `skills.yaml` and install them into each selected
   agent through that agent's native mechanism, at project or global scope.
2. Record the resolved plugin identity, version, integrity and per-agent
   result in `skills.lock.yaml`, so `skm check` can detect drift.
3. Prevent the same skill from being delivered twice to one agent as both a
   link and a plugin.
4. Keep link-only manifests and behavior unchanged.

## Non-Goals

- Building or publishing plugins (companion workspace spec).
- Hosting a marketplace inside SKM's registry (open question; not assumed).
- Installing hooks, MCP servers or LSP servers on the user's behalf. SKM
  only installs plugins that its own validation finds limited to skills and
  agent definitions, unless a later spec widens this.
- Managing vendor-curated marketplace plugins unrelated to `skills.yaml`.

## Proposed Behavior

### Manifest contract

An optional top-level `plugins` list in `skills.yaml`:

```yaml
plugins:
  - name: workspace-toolkit
    marketplace: <git-url-or-owner/repo>  # catalog source
    version: 0.20.0                       # exact pin
    agents: [claude, codex, copilot]      # optional; defaults to manifest agents
```

- `version` is exact, and resolution fails when the catalog's entry differs.
- An agent listed for a plugin is the plugin's delivery target. For that
  agent, SKM skips links for any skill the plugin provides and reports the
  skip once.
- Unsupported agents for plugin delivery fail validation with the list of
  supported agents. They never silently fall back to links.

### Installation

- `skm install` resolves each plugin from its catalog and verifies the pinned
  revision or digest. It then installs through the agent's native CLI when
  available, using the scope from `--global` (user) or project scope by
  default where the agent supports it.
- If a required native CLI is missing, SKM reports the agent as not installed
  and exits nonzero. It does not write vendor state files directly. Direct
  file installation is an open question.
- Cursor has no CLI install command. SKM registers the marketplace and
  reports the remaining in-app step as a manual action. It does not claim
  installation.
- Global installs reuse the user-owned manifest and home from the 0.10.0
  [global user installation](../../development/configuration/global-user-installation.md)
  contract.

### Lockfile and checks

- `skills.lock.yaml` gains plugin entries: name, marketplace, version,
  resolved revision or digest, and per-agent `{scope, status}`. Status is one
  of `installed`, `manual-action-required` or `failed`.
- `skm check` verifies each installed entry through native list commands
  (for example `claude plugin list --json` and `agy plugin list --json`)
  and fails on a missing, disabled or different-version plugin.
- `skm list` shows plugins alongside skills.
- `skm remove` uninstalls through the native CLI and removes lock entries.
  `skm clean` reports, but does not delete, plugin-provided skills that
  collide with stale links.

## Compatibility and Migration

- Additive manifest field. Manifests without `plugins` behave exactly as
  before. Older SKM versions reject or ignore the field per existing
  unknown-field rules, and the minimum SKM version must be documented in the
  workspace toolkit.
- Migrating an agent from links to a plugin: SKM removes its own managed
  links for the plugin's skills for that agent, then installs the plugin. It
  never removes unmanaged links. It reports them as collisions.
- Rollback: repin `version` or delete the `plugins` entry, then run
  `skm install`. Links return for agents no longer receiving the plugin.

## Security

- Native CLIs may execute marketplace-declared commands (for example Claude's
  `--accept-command`). SKM must never auto-accept such commands, and must
  refuse plugins whose validated content includes hooks, MCP servers,
  binaries or install scripts.
- Catalog sources and pinned revisions are recorded in the lockfile. A
  moving ref without a pin is rejected.
- Native CLI invocations use argument vectors, never shell strings.

## Affected Areas

- `src/config.rs`, `src/config_editor.rs` (manifest `plugins` field)
- New plugin module, plus `src/installer.rs`, `src/linker.rs` (delivery selection, link skipping)
- `src/remover.rs`, `src/cleaner.rs` (uninstall and collision reporting)
- Lockfile schema and `skm check` / `skm list`
- `tests/`, `README.md`, `Taskfile.yml` (new focused test task)

## Acceptance Criteria

| # | Criterion | Validation evidence |
| --- | --- | --- |
| A1 | A manifest without `plugins` produces byte-identical lockfiles and links compared with the previous release. | Regression test |
| A2 | `plugins` entries validate: exact version, supported agents, known catalog, and clear errors otherwise. | Unit tests |
| A3 | `skm install` installs a pinned plugin into Claude Code, Codex, Gemini CLI, Antigravity and Copilot via native CLIs at project and global scope. | Isolated integration tests with native CLIs, or recorded gaps per missing CLI |
| A4 | Cursor reports `manual-action-required`, and SKM never claims it as installed. | Unit test with a fake runner |
| A5 | For an agent receiving the plugin, SKM creates no links for its skills and removes only its own previously managed links. | Integration test |
| A6 | `skm check` fails on a missing, disabled or version-drifted plugin and passes after `skm install`. | Integration test with a fake runner plus one native run |
| A7 | SKM refuses plugins containing hooks, MCP servers, binaries or install scripts, and never auto-accepts marketplace commands. | Negative tests |
| A8 | `skm remove` uninstalls via the native CLI and clears lock entries. | Integration test |

## Validation Gates

Changed components first: new unit and integration tests through
`task test`, then `task check` (which includes `versions:check`,
`workspace:check` and `coordination:check`) and `task build`. Affected
consumers: `task test:global-home` for global scope and `task test:toolkit`
plus `task test:bundle` for link selection. Native-CLI integration (A3, A6)
runs only where the CLI is installed. Missing CLIs are recorded gaps, not
passes. Final verification follows the pinned SDLC in
`workspace/instructions/tech/sdlc.md`.

## Delivery Steps

1. After 0.10.0 is released, register `skm-agent-plugins` (0.10.0 → 0.11.0)
   and resolve the open questions.
2. Add the manifest field, validation and lockfile schema (A1, A2).
3. Add the native-runner abstraction with a fake runner, and the Claude and
   Codex adapters (A3 partial, A6, A7).
4. Add the Gemini, Antigravity and Copilot adapters, plus Cursor manual
   reporting (A3, A4).
5. Add delivery selection and link migration, plus remove and clean (A5, A8).
6. Update the README, and run native-CLI evidence per agent.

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
| Native CLI only, or also direct file installation when a CLI is missing? | Native CLI only | Step 3 |
| Should SKM's registry host plugin catalogs, or only reference external marketplaces? | External marketplace reference only | Step 2 |
| Does a `plugins` entry name agents explicitly, or default to all manifest agents that support plugins? | Default to manifest agents with plugin support | Step 2 |
| Should project scope be the default where both scopes exist? | Project scope; `--global` selects user scope | Step 3 |
