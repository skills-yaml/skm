# Metapackage-Attached Plugin Delivery

State: backlog
Primary Feature: `workspace-toolkit`
Status Rationale: Backlog specification updated on 2026-12-23 to incorporate `gpt-6.3-astra` cross-repository review findings (R3, R6, R7, R8, R10) and settled user decisions (`delivery: auto` default, lockfile schema 3 upfront, `com.github.copilot/agents/*.md` allowlist, ID-only `bundle_plugins` + `enhancements`, and explicit `skm migrate-plugins`). Implementation awaits companion `skills-yaml/registry` `bundle_versions`/`bundle_plugins` readiness.

## Problem and Outcome

PR #96 (`bd91194` on `development`) implemented native agent plugin installation under a separate top-level `plugins:` list in `skills.yaml` ([agent-plugin-support.md](../../development/agents/agent-plugin-support.md)), while SKM `0.10.0` introduced declarative `kind: bundle` metapackage entries in `skills:` ([bundle-skill-entries.md](../../test/workspace-toolkit/bundle-skill-entries.md)). Exposing two parallel multi-skill package concepts splits the user workflow:

- `skm search`, `skm add`, `skm init`, `skm skill outdated`, and `skm skill upgrade` operate on `kind: bundle` metapackages, not `plugins:`.
- Users must hand-author `plugins:` source paths and release tags and manage overlap with bundle/skill entries.
- Most native plugin adapters (Codex, Gemini CLI, Antigravity, Copilot) require global scope, whereas `kind: bundle` is currently project-only and `~/.skm/skills.lock.yaml` stores plugin state only.
- Independent resolution of `kind: bundle` (`latest` / `default`) and `plugins:` (exact pin) risks version drift and stale native installations after upgrades.

**Outcome:** Unify the public multi-skill UX around **one** concept — the **metapackage (`kind: bundle`)** — where native plugin delivery is an optional capability of a published bundle release ("it has it or not"). SKM resolves each bundle once, verifies any associated plugin artifact from a trusted registry origin, and runs a single operation-aware delivery planner across all lifecycle commands to install via qualified native plugin routes where safe and via skill symlinks everywhere else.

**Non-goals:**
- Removing or breaking backward-compatible reading/reconciliation of legacy `plugins:` entries or schema-2 lockfiles before users run `skm migrate-plugins`.
- Allowing hooks, MCP servers, or LSP servers inside plugin packages (only regular files/directories, with `com.github.copilot/agents/*.md` allowlisted alongside `agents/*.md` per the 2026-12-23 user decision; max 256 files / 10 MiB).
- Qualifying specific native agent CLIs inside this spec (`QUALIFIED` remains independently governed per [agent-plugin-support.md](../../development/agents/agent-plugin-support.md)).
- Changing local toolkit bundles (`bundles:` top-level key in `skills.yaml`).

## Scope and Contracts

### 1. Unified Manifest Contract (`skills.yaml`)

Keep `kind: bundle` in `skills:` as the single public metapackage declaration in both project `skills.yaml` and global `~/.skm/skills.yaml`, adding an optional `delivery` policy:

```yaml
skills:
  - name: workspace/all-workspace-skills
    kind: bundle
    version: latest
    source: default
    delivery: auto # optional; defaults to auto (auto | links | native)
```

| Delivery policy | Behavior |
| --- | --- |
| `auto` *(default)* | Prefer qualified native plugin delivery when safe and supported for the agent/scope; otherwise deliver member skills via symlinks and report the fallback reason. |
| `links` | Always deliver member skills via traditional symlinks, skipping upstream native plugin verification and prohibiting native installation or restoration (while still permitting ownership-verified native inspection and uninstall to clean up any prior native installation). |
| `native` | Require verified native plugin delivery for applicable targets and fail closed when unavailable, withdrawn, or conflicted. |

- `delivery` is valid only on `kind: bundle` entries; unknown values or use on `kind: skill` entries are rejected at manifest load time.
- **Default policy (User decision 2026-12-23):** Omitting `delivery` on `kind: bundle` defaults to `auto`; users who want link-only behavior set `delivery: links`.
- Legacy top-level `plugins:` declarations remain readable and reconcilable during migration (including explicit per-agent selections). Overlapping `kind: bundle` and `plugins:` declarations targeting the same skill/agent set are rejected before mutation.
- **Legacy migration UX (User decision 2026-12-23):** Provide an explicit `skm migrate-plugins` command (supporting `--dry-run`, `--yes`, and `--global`) that proves an equivalent bundle release exists before rewriting `skills.yaml`, preserving recovery journals and verified native ownership records.

### 2. Registry Release Association & Content Policy (R3, R4, R6, R7, R10)

Alongside `bundle_versions` in `skills/<ns>/manifest.yaml`, schema-2 publishers may declare an optional ID-only `bundle_plugins` mapping bound to exact bundle releases:

```yaml
bundle_plugins:
  all-workspace-skills:
    "0.20.0":
      id: workspace-toolkit
      enhancements: [agents] # optional validated projection
```

- SKM resolves the bundle release **once** (`latest` / `default` selects the greatest numeric `bundle_versions` release; exact pins remain unchanged).
- If that exact bundle release has a `bundle_plugins` entry, SKM inherits the plugin version from the bundle release key and derives the immutable path (`plugins/<ns>/<id>/v<version>/`) and annotated tag (`plugin/<ns>/<id>/v<version>`), pinning the resolved commit SHA reachable from Registry `main` in the lockfile.
- Legacy bundles without `bundle_versions` history remain link-only.
- **Trusted origin boundary (R6):** Native plugin resolution is restricted strictly to explicitly trusted registry origins (`skills-yaml/registry`). Bundles from private or custom registries never resolve plugin artifacts against the public registry.
- **Content policy update (R3, R10):** Extend `src/registry/plugin.rs` to allowlist `com.github.copilot/agents/*.md` (regular Markdown agent profiles only) alongside `agents/*.md`, keeping the exact **256-file / 10-MiB** limit and continuing to reject symlinks, gitlinks, traversal, hooks, MCP servers, and LSP servers.
- **Provenance vs. capability separation:**
  - *Unavailable capability* (no `bundle_plugins` entry, link-only agent, unqualified CLI/version/scope, non-Linux host, or shared-directory conflict in `auto` mode) permits fallback to symlinks with explicit reason reporting.
  - *Invalid provenance or safety failure* (missing advertised non-withdrawn plugin artifact, withdrawn release in current `WITHDRAWN.yaml`, moved/unverified tag, content-policy violation, integrity mismatch, or declined interactive consent) MUST fail closed for native delivery and MUST NOT silently fall back to symlinks.

### 3. Exact Equivalence & Link Suppression (R6, R7)

- Before suppressing any skill symlink for an agent receiving a native plugin, SKM MUST verify **exact published member-set equality** between the verified plugin's embedded skills and the resolved `bundle_versions` members: canonical `<namespace>/<skill>` IDs, exact versions, relative paths, file bytes, **and executable file modes**.
- Transitive same-registry dependencies expanded by bundle resolution that are not part of the verified plugin's published member set MUST continue to be linked as symlinks, preserving shared ownership across bundles and standalone skill entries.
- Non-skill plugin payloads permitted by `PLUGIN_STRUCTURE.md` (`agents/`, `com.github.copilot/agents/`) are surfaced via the Registry's validated `enhancements` projection in `skm search` (text and `--json`), install previews, and docs; skills remain the guaranteed portable contract across all 16 agents.

### 4. Global Bundles, Lockfile Schema 3 & Shared-Directory Conflicts (R1, R2, R5)

- **Global bundles (R1):** Enable `kind: bundle` entries in `~/.skm/skills.yaml` across `add`, `install`, `check`, `list`, `remove`, `skill outdated`, and `skill upgrade`.
- **Lockfile schema 3 (User decision 2026-12-23):** Commit upfront to **lockfile schema 3** for combined global bundle + plugin state (persisting bundle membership, delivery mode, outputs, and verified native ownership). Retain schema 1 for ordinary link-only projects and schema 2 reading/reconciliation for existing plugin locks during migration, backed by migration and downgrade tests.
- **Shared-directory conflicts (R2):** When multiple selected agents share one physical skill directory (for example global Codex and link-only Goose sharing `~/.agents/skills`):
  - Under `delivery: auto`, SKM resolves the conflict **before** executing any native command by selecting symlink delivery for the entire conflicting directory group and reporting the reason.
  - Under `delivery: native`, SKM refuses the conflicting plan before mutation and names the conflicting agents.

### 5. Operation-Aware Unified Delivery Planner (R7, R8)

Introduce one shared delivery planner consumed by `install`, `check`, `list`, `remove`, `skill use`, `skill outdated`, and `skill upgrade`, evaluating verification and recovery **by operation**:

```text
skills.yaml + operation (install | check | list | remove | use | outdated | upgrade)
  -> Resolve bundles and transitive dependency closure (single release resolution)
  -> Evaluate delivery policy by operation:
       - delivery: links -> skip upstream native plugin verification and prohibit native install/restore; permit ownership-verified native inspection and uninstall to reconcile/remove any prior native state using lockfile ownership
       - remove -> uninstall existing native state safely using verified lockfile ownership evidence even if upstream plugin was withdrawn
       - install/upgrade/use (auto | native) -> resolve optional exact plugin (trusted origins), verify tag/SHA/WITHDRAWN.yaml and exact member+mode equivalence
  -> Evaluate agent capabilities, scope, and shared-directory conflicts before mutation
  -> Validated delivery plan (native plugin ops + symlink ops + lockfile reconciliation)
```

- Reuse PR #96's verification, transactional compensation, per-scope serialization lock, recovery journal, and native ownership guards.
- Current Registry `WITHDRAWN.yaml` governs eligibility (including for historical exact pins): SKM MUST prohibit installing or restoring withdrawn plugin content, while still permitting safe uninstallation/removal or switching to `delivery: links`.

## Approval and Dependencies

- **User product decisions (2026-12-22 / 2026-12-23):**
  - Single public `kind: bundle` concept with optional plugin delivery; `delivery` defaults to `auto`.
  - Allowlist `com.github.copilot/agents/*.md` in Registry and SKM before publication (R3 Option B).
  - Lockfile schema 3 upfront for combined global bundle + plugin state.
  - ID-only `bundle_plugins` + optional validated `enhancements` list in Registry.
  - Explicit `skm migrate-plugins` command for legacy `plugins:` migration.
- **Prerequisites:**
  - Companion `skills-yaml/registry` `bundle_versions`, `bundle_plugins`, `enhancements`, and `com.github.copilot/agents/*.md` allowlist (`docs/specs/development/bundle-attached-plugin-releases.md`).
  - Confirmation of `development` post-merge CI (`bd91194`) for [agent-plugin-support.md](../../development/agents/agent-plugin-support.md).
- **Shared release ordering & rollover:** Joins the open `skm-agent-plugins` (`0.11.0`, `status: applied`) reservation because only one open SKM reservation is permitted per component. Recheck `workspace/releases.json` at both **development start and handoff**: if `0.11.0` publishes to production before this work is included (even after implementation has started), reconcile the ledger and open a fresh `0.12.0` (`minor`) reservation before integration.

## Acceptance Criteria

| ID | Observable criterion | Planned evidence |
| --- | --- | --- |
| AC-1 | `skills.yaml` accepts optional `delivery: auto \| links \| native` (default `auto`) on `kind: bundle` entries in both project and global scopes, rejects invalid values or use on `kind: skill`, and preserves legacy `plugins:` reading while rejecting overlapping bundle/plugin targets. | Unit and integration tests in `config::tests` and `tests/plugin_manifest.rs`. |
| AC-2 | Registry resolution reads optional ID-only `bundle_plugins` + `enhancements` bound to exact `bundle_versions` releases, resolves `latest` once to derive the exact plugin pin + commit SHA, restricts native resolution to trusted origins, allowlists `com.github.copilot/agents/*.md` within 256 files / 10 MiB, and fails closed on missing/withdrawn/invalid provenance for native delivery. | Unit and fixture tests in `registry::plugin::tests` and `linker::tests`. |
| AC-3 | Link suppression occurs only after verifying exact published member-set equality (canonical IDs, versions, relative paths, file bytes, and executable modes); uncovered transitive dependencies remain linked with preserved ownership. | Integration tests in `plugin::delivery::tests` and `tests/plugin_cli.rs`. |
| AC-4 | Global `kind: bundle` works across `add`, `install`, `check`, `list`, `remove`, `skill outdated`, and `skill upgrade` using lockfile schema 3, while retaining schema-1 link-only compatibility and schema-2 migration/downgrade safety. | Integration tests in `tests/global_home.rs`, `tests/bundle_maintenance.rs`, and `tests/plugin_lock_schema2.rs`. |
| AC-5 | Shared-directory mixed-delivery conflicts (e.g. Codex + Goose on `.agents/skills`) fall back to symlinks for the full conflicting group before any native mutation under `delivery: auto`, and fail closed before mutation under `delivery: native`. | Unit and integration tests in `plugin::delivery::tests` and `tests/plugin_scope_preflight.rs`. |
| AC-6 | One operation-aware delivery planner governs `install`, `check`, `list`, `remove`, `skill use`, `skill outdated`, and `skill upgrade`, allowing `delivery: links` and safe native removal even when an upstream plugin is withdrawn while prohibiting installation/restoration of withdrawn content. | Integration tests in `tests/plugin_cli.rs` and `tests/bundle_maintenance.rs`. |
| AC-7 | `skm search` (text and `--json`) and install previews consume the Registry's validated `enhancements` projection and report plugin availability, native-only enhancements, and explicit fallback reasons when symlink delivery is selected. | Unit and CLI tests in `search::tests`, `search_cli_tests`, and `tests/plugin_cli.rs`. |
| AC-8 | `skm migrate-plugins` verifies equivalent bundle release coverage before rewriting `skills.yaml`, preserves recovery journals and ownership evidence, and passes full `task check` and `task test`. | Integration tests plus `task check`, `task test`, and CI validation on `development` and `main`. |

## Affected Areas and Ordered Plan

1. **Registry release association, policy allowlist & exact equivalence (`src/registry/plugin.rs`, `src/search.rs`, `src/linker.rs`):** Parse ID-only `bundle_plugins` + `enhancements` alongside `bundle_versions`, enforce trusted-origin gating (R6), allowlist `com.github.copilot/agents/*.md` within 256 files / 10 MiB (R3/R10), derive exact plugin pins + commit SHAs from single bundle resolution (R4), and verify exact published member-set + executable-mode equivalence (R6).
2. **Global bundle support & lockfile schema 3 (`src/main.rs`, `src/config.rs`, `src/installer.rs`, `src/plugin/lock.rs`, `src/remover.rs`, `src/cleaner.rs`):** Lift the project-only restriction on `kind: bundle` (R1) and implement lockfile schema 3 with schema-1 preservation and schema-2 migration/downgrade tests (R5).
3. **Operation-aware unified delivery planner & lifecycle reconciliation (`src/plugin/delivery.rs`, `src/plugin/engine.rs`, `src/version_manager.rs`, `src/main.rs`):** Implement `delivery: auto | links | native` (default `auto`), pre-mutation shared-directory fallback in `auto` mode (R2), withdrawal-safe `links`/`remove` behavior (R8), and unified lifecycle planning across `install`, `check`, `list`, `remove`, `skill use`, `outdated`, and `upgrade` (R7).
4. **Search indicators, docs & `skm migrate-plugins` (`src/search.rs`, `src/main.rs`, `README.md`, `workspace/docs/installation-scopes.md`):** Surface plugin availability, validated `enhancements`, and fallback reasons in `skm search` / previews (R7/R8), and implement `skm migrate-plugins` for verified legacy `plugins:` migration (R5).

## Validation, Compatibility and Risk

- **Iterative Taskfile stages (dependency order):**
  1. Changed-component suites first: `task test:bundle` and `task test:plugins`.
  2. Direct/transitive consumers after pass: `task test:global-home`, `task test:toolkit`, and `task test:registry-format`.
  3. Governance gates on spec/catalog/ledger changes: `task workspace:check`, `task versions:check`, `task coordination:check`.
- **Final verification (`workspace-docs@7.0.0`):** After independent exact-candidate review and fixes stabilize, freeze the candidate and run full `task check` and `task test`, then verify actual combined `development` and `main` CI runs (`Validate` / `Release Artifacts`).
- **Risks & mitigations:**
  - *Silent downgrade on security/provenance failure:* Mitigated by strictly separating capability fallback (`auto` -> links) from provenance/consent/integrity/withdrawal errors (always fail closed for native delivery).
  - *Withdrawal deadlocks (R8):* Mitigated by operation-aware planning so `delivery: links` and `remove` can cleanly uninstall withdrawn native state without restoring withdrawn content.
  - *Cross-platform/qualification gap:* `QUALIFIED` remains independently governed per `agent-plugin-support.md` and `SystemRunner` is Linux-only; symlink fallback guarantees immediate cross-platform delivery while native routes qualify incrementally.
  - *Lockfile migration/downgrade risk:* Mitigated by schema-3 migration and downgrade tests plus preserving schema 1 for link-only projects.

## Version Impact

| Component | Impact | Release | Rationale |
| --- | --- | --- | --- |
| skm | minor | skm-agent-plugins | Adds `delivery` policy (default `auto`), global `kind: bundle`, lockfile schema 3, `bundle_plugins`/`enhancements` resolution, `com.github.copilot/agents/*.md` allowlist, and `skm migrate-plugins`; joins applied `0.11.0` (baseline `0.10.0`), rechecked at development start and handoff (reserving `0.12.0` if `0.11.0` publishes first). |

## Memory Impact

Status: pending

Rationale: Backlog specification only. When this spec enters `development` and reaches `done`, record the durable product decisions (`kind: bundle` as single public multi-skill concept, `delivery: auto` default, lockfile schema 3, `com.github.copilot/agents/*.md` allowlist, and `skm migrate-plugins`) in `workspace/agents/memory/decisions.md` and `workspace/agents/memory/changelog.md`.

## Evidence and Lifecycle Events

- **2026-12-22:** User decided to keep `kind: bundle` metapackages as the single public multi-skill concept with plugin delivery as an optional metapackage feature; Codex (`gpt-6.3-astra`) reviewed initial plan.
- **2026-12-23:** Updated with `gpt-6.3-astra` cross-repo review fixes (R3, R6, R7, R8, R10) and settled user decisions (`delivery: auto` default, schema 3 upfront, `com.github.copilot/agents/*.md` allowlist, ID-only `bundle_plugins` + `enhancements`, `skm migrate-plugins`).
- **2026-12-27:** The Registry spec records a cross-repo re-review by Claude Opus 5.6 agents, with five actions for SKM. They are open, except that the overlay allowlist no longer blocks the first package.
- **2026-12-28:** This spec merged into `development` through PR #97 at `22a1d82`. Registry #108 (`1555b19`) integrated `bundle_versions`, `bundle_plugins`, `enhancements` and the overlay allowlist into Registry `develop`; release through Registry `main` is pending.
- **2026-12-28:** With the user's approval, Workspace #176 removed the Copilot overlay from the toolkit package. The SKM allowlist in section 2 is therefore not needed for that package. Whether SKM still adds it is open.
- **2026-12-28:** Toolkit 0.20.0 was published link-only, so the `0.20.0` attachment in section 2 is illustrative only.
- **Pending:** the open Registry actions for SKM, release of the Registry contract through `main`, and transition to `development`.
