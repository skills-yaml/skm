# Metapackage-Attached Plugin Delivery

State: backlog
Primary Feature: `workspace-toolkit`
Status Rationale: Backlog specification drafted on 2026-12-22 following the user decision to keep `kind: bundle` metapackages as the single public multi-skill concept with plugin delivery as an optional metapackage feature, incorporating the `gpt-6.3-astra` architectural review findings (R1–R8) against `development` (`bd91194`). Implementation is blocked on the companion `skills-yaml/registry` `bundle_plugins` publication contract and open default-policy decisions.

## Problem and Outcome

PR #96 (`bd91194` on `development`) implemented native agent plugin installation under a separate top-level `plugins:` list in `skills.yaml` ([agent-plugin-support.md](../../development/agents/agent-plugin-support.md)), while SKM `0.10.0` introduced declarative `kind: bundle` metapackage entries in `skills:` ([bundle-skill-entries.md](../../test/workspace-toolkit/bundle-skill-entries.md)). Exposing two parallel multi-skill package concepts splits the user workflow:

- `skm search`, `skm add`, `skm init`, `skm skill outdated`, and `skm skill upgrade` operate on `kind: bundle` metapackages, not `plugins:`.
- Users must hand-author `plugins:` source paths and release tags and manage overlap with bundle/skill entries.
- Most native plugin adapters (Codex, Gemini CLI, Antigravity, Copilot) require global scope, whereas `kind: bundle` is currently project-only and `~/.skm/skills.lock.yaml` stores plugin state only.
- Independent resolution of `kind: bundle` (`latest` / `default`) and `plugins:` (exact pin) risks version drift and stale native installations after upgrades.

**Outcome:** Unify the public multi-skill UX around **one** concept — the **metapackage (`kind: bundle`)** — where native plugin delivery is an optional capability of a published bundle release ("it has it or not"). SKM resolves each bundle once, verifies any associated plugin artifact from a trusted registry origin, and runs a single delivery planner across all lifecycle commands to install via qualified native plugin routes where safe and via skill symlinks everywhere else.

**Non-goals:**
- Removing or breaking backward-compatible reading/reconciliation of legacy `plugins:` entries or schema-2 lockfiles before an explicit migration path is verified.
- Allowing hooks, MCP servers, or LSP servers inside plugin packages (PR #96's `PLUGIN_STRUCTURE.md` content policy remains unchanged).
- Qualifying specific native agent CLIs inside this planning spec (`QUALIFIED` remains independently governed per [agent-plugin-support.md](../../development/agents/agent-plugin-support.md)).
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
    delivery: auto # optional: auto | links | native
```

| Delivery policy | Behavior |
| --- | --- |
| `auto` | Prefer qualified native plugin delivery when safe and supported for the agent/scope; otherwise deliver member skills via symlinks. |
| `links` | Always deliver member skills via traditional symlinks, never invoking native plugin CLIs. |
| `native` | Require verified native plugin delivery for applicable targets and fail closed when unavailable or conflicted. |

- `delivery` is valid only on `kind: bundle` entries; unknown values or use on `kind: skill` entries are rejected at manifest load time.
- Existing manifests without `delivery` preserve link-only behavior until the default-policy decision in Open Questions is resolved (conservative default: `links` for legacy manifests or explicit opt-in to `auto`).
- Legacy top-level `plugins:` declarations remain readable and reconcilable during migration (including explicit per-agent selections). Overlapping `kind: bundle` and `plugins:` declarations targeting the same skill/agent set are rejected before mutation.

### 2. Registry Release Association (`skills-yaml/registry`)

Alongside `bundle_versions` in `skills/<ns>/manifest.yaml`, schema-2 publishers may declare an optional `bundle_plugins` mapping bound to exact bundle releases:

```yaml
bundle_plugins:
  all-workspace-skills:
    "0.20.0":
      id: workspace-toolkit
```

- SKM resolves the bundle release **once** (`latest` / `default` selects the greatest numeric `bundle_versions` release; exact pins remain unchanged).
- If that exact bundle release has a `bundle_plugins` entry, SKM derives the exact plugin version, immutable path (`plugins/<ns>/<id>/v<version>/`), and annotated tag (`plugin/<ns>/<id>/v<version>`) from the resolved release.
- Legacy bundles without `bundle_versions` history remain link-only.
- **Trusted origin boundary (R6):** Native plugin resolution is restricted strictly to explicitly trusted registry origins (`skills-yaml/registry`). Bundles from private or custom registries never resolve plugin artifacts against the public registry.
- **Provenance vs. capability separation:**
  - *Unavailable capability* (no `bundle_plugins` entry, link-only agent, unqualified CLI/version/scope, non-Linux host, or shared-directory conflict in `auto` mode) permits fallback to symlinks with explicit reason reporting.
  - *Invalid provenance or safety failure* (missing advertised plugin artifact, withdrawn release in `WITHDRAWN.yaml`, moved/unverified tag, content-policy violation, integrity mismatch, or declined interactive consent) MUST fail closed and MUST NOT silently fall back to symlinks.

### 3. Content Equivalence & Link Suppression (R3)

- Before suppressing any skill symlink for an agent receiving a native plugin, SKM MUST verify that the plugin's embedded skills match the resolved bundle members by canonical skill ID (`<namespace>/<skill>`), exact version, and verified content digest.
- Transitive same-registry dependencies expanded by bundle resolution that are not demonstrably provided by the verified plugin MUST continue to be linked as symlinks, preserving shared ownership across bundles and standalone skill entries.
- Non-skill plugin payloads permitted by `PLUGIN_STRUCTURE.md` (such as `agents/` definitions) are disclosed as native-only enhancements in `skm search` (text and JSON), install previews, and documentation; skills remain the guaranteed portable contract across all 16 agents.

### 4. Global Bundles & Shared-Directory Conflict Resolution (R1, R2)

- **Global bundles (R1):** Enable `kind: bundle` entries in `~/.skm/skills.yaml` (`skm add --global`, `skm install --global`, `skm check --global`, `skm list --global`, `skm remove --global`, `skm skill outdated --global`, `skm skill upgrade --global`), persisting resolved bundle membership, delivery mode, outputs, and ownership in the global lockfile.
- **Shared-directory conflicts (R2):** When multiple selected agents share one physical skill directory (for example global Codex and link-only Goose sharing `~/.agents/skills`):
  - Under `delivery: auto`, SKM resolves the conflict **before** executing any native command by selecting symlink delivery for the entire conflicting directory group and reporting the reason.
  - Under `delivery: native`, SKM refuses the conflicting plan before mutation and names the conflicting agents.

### 5. Unified Delivery Planner & Lockfile Compatibility (R5, R7)

Introduce one shared delivery planner consumed by `install`, `check`, `list`, `remove`, `skill use`, `skill outdated`, and `skill upgrade`:

```text
skills.yaml
  -> Resolve bundles and transitive dependency closure (single release resolution)
  -> Resolve optional exact plugin artifacts (trusted origins only)
  -> Verify canonical skill/version/content equivalence
  -> Evaluate agent capabilities, scope, and delivery policy
  -> Resolve shared-directory conflicts before mutation
  -> Validated delivery plan (native plugin ops + symlink ops + lockfile reconciliation)
```

- Reuse PR #96's verification, transactional compensation, per-scope serialization lock, recovery journal, and native ownership guards.
- When an upgrade or delivery-policy change transitions a bundle from native plugin delivery to symlinks (or updates its release), the planner reconciles and removes/updates the prior native installation transactionally without leaving orphaned plugins.
- **Lockfile compatibility:** Retain schema 1 for ordinary link-only projects and schema 2 for existing plugin state. Introduce a schema bump (e.g. schema 3) only if global bundle membership and per-bundle delivery records cannot be represented cleanly without breaking existing schema-2 readers, and preserve verified native ownership evidence across schema upgrades.

## Approval and Dependencies

- **User product decision (2026-12-22):** Keep `kind: bundle` metapackages as the single public multi-skill concept and treat plugin delivery as an optional feature of a metapackage; incorporate `gpt-6.3-astra` review suggestions (R1–R8).
- **Prerequisites:**
  - Companion `skills-yaml/registry` contract adding `bundle_plugins` alongside `bundle_versions` and publishing verifiable plugin releases.
  - Confirmation of `development` post-merge CI (`bd91194`) for [agent-plugin-support.md](../../development/agents/agent-plugin-support.md).
- **Shared release ordering:** This backlog spec joins the open `skm-agent-plugins` (`0.11.0`) reservation (`status: applied`) because only one open SKM release reservation is permitted per component. Merge and publication order: if `agent-plugin-support.md` publishes `0.11.0` to production before this spec enters `development`, this spec MUST open a fresh `0.12.0` (`minor`) reservation in `workspace/releases.json` before implementation begins.

## Acceptance Criteria

| ID | Observable criterion | Planned evidence |
| --- | --- | --- |
| AC-1 | `skills.yaml` accepts optional `delivery: auto \| links \| native` on `kind: bundle` entries in both project and global scopes, rejects invalid values or use on `kind: skill`, and preserves legacy `plugins:` reading while rejecting overlapping bundle/plugin targets. | Unit and integration tests in `config::tests` and `tests/plugin_manifest.rs`. |
| AC-2 | Registry resolution reads optional `bundle_plugins` bound to exact `bundle_versions` releases, resolves `latest` once to derive the exact plugin pin, restricts native resolution to trusted registry origins, and fails closed on missing advertised artifacts, withdrawn releases, or integrity failures. | Unit and fixture tests in `registry::plugin::tests` and `linker::tests`. |
| AC-3 | Link suppression occurs only after verifying canonical skill ID, version, and content equivalence between the verified plugin and resolved bundle members; uncovered transitive dependencies remain linked with preserved ownership. | Integration tests in `plugin::delivery::tests` and `tests/plugin_cli.rs`. |
| AC-4 | Global `kind: bundle` works across `add`, `install`, `check`, `list`, `remove`, `skill outdated`, and `skill upgrade`, persisting bundle membership, delivery state, and ownership in the global lockfile without regressing schema-1/schema-2 compatibility. | Integration tests in `tests/global_home.rs`, `tests/bundle_maintenance.rs`, and `tests/plugin_lock_schema2.rs`. |
| AC-5 | Shared-directory mixed-delivery conflicts (e.g. Codex + Goose on `.agents/skills`) fall back to symlinks for the full conflicting group before any native mutation under `delivery: auto`, and fail closed before mutation under `delivery: native`. | Unit and integration tests in `plugin::delivery::tests` and `tests/plugin_scope_preflight.rs`. |
| AC-6 | One shared delivery planner governs `install`, `check`, `list`, `remove`, `skill use`, `skill outdated`, and `skill upgrade`, cleanly reconciling prior native installations on version upgrades or delivery-mode switches. | Integration tests in `tests/plugin_cli.rs` and `tests/bundle_maintenance.rs`. |
| AC-7 | `skm search` (text and `--json`) and install previews report published plugin availability, native-only enhancements (e.g. `agents/`), and explicit fallback reasons when symlink delivery is selected. | Unit and CLI tests in `search::tests`, `search_cli_tests`, and `tests/plugin_cli.rs`. |
| AC-8 | Legacy `plugins:` migration path verifies equivalent bundle release coverage before migrating, preserves recovery journals and ownership evidence, and passes full `task check` and `task test`. | Integration tests plus `task check`, `task test`, and CI validation on `development` and `main`. |

## Affected Areas and Ordered Plan

1. **Registry release association & content-equivalence contract (`src/registry/plugin.rs`, `src/search.rs`, `src/linker.rs`):** Parse optional `bundle_plugins` alongside `bundle_versions`, enforce trusted-origin gating (R6), derive exact plugin pins from single bundle resolution (R4), and verify canonical skill/version/content equivalence (R3).
2. **Global bundle support & lockfile evolution (`src/main.rs`, `src/config.rs`, `src/installer.rs`, `src/plugin/lock.rs`, `src/remover.rs`, `src/cleaner.rs`):** Lift the project-only restriction on `kind: bundle` (R1) and persist global bundle membership, delivery mode, and ownership compatibly alongside schema-1/schema-2 locks (R5).
3. **Unified delivery planner & lifecycle reconciliation (`src/plugin/delivery.rs`, `src/plugin/engine.rs`, `src/version_manager.rs`, `src/main.rs`):** Implement `delivery: auto | links | native`, pre-mutation shared-directory fallback in `auto` mode (R2), and unified lifecycle planning across `install`, `check`, `list`, `remove`, `skill use`, `outdated`, and `upgrade` (R7).
4. **Search indicators, docs & legacy migration (`src/search.rs`, `src/main.rs`, `README.md`, `workspace/docs/installation-scopes.md`):** Surface plugin availability, native-only enhancements, and fallback reasons in `skm search` / previews (R8), and provide verified migration from legacy `plugins:` declarations (R5).
5. **Native qualification & cross-platform integration:** Independently qualify native CLI routes in `src/plugin/adapters.rs` and verify Linux/macOS/Windows fallback behavior in CI.

## Validation, Compatibility and Risk

- **Iterative Taskfile stages (dependency order):**
  1. Changed-component suites first: `task test:bundle` and `task test:plugins`.
  2. Direct/transitive consumers after pass: `task test:global-home`, `task test:toolkit`, and `task test:registry-format`.
  3. Governance gates on spec/catalog/ledger changes: `task workspace:check`, `task versions:check`, `task coordination:check`.
- **Final verification (`workspace-docs@7.0.0`):** After independent exact-candidate review and fixes stabilize, freeze the candidate and run full `task check` and `task test`, then verify actual combined `development` and `main` CI runs (`Validate` / `Release Artifacts`).
- **Risks & mitigations:**
  - *Silent downgrade on security/provenance failure:* Mitigated by strictly separating capability fallback (`auto` -> links) from provenance/consent/integrity errors (always fail closed).
  - *Orphaned native installations on upgrade or policy switch:* Mitigated by unified planner reconciliation and preserved recovery journals.
  - *Cross-platform/qualification gap (R8):* `QUALIFIED` is currently empty and `SystemRunner` is Linux-only; symlink fallback guarantees immediate cross-platform delivery while native routes qualify incrementally.
  - *Lockfile downgrade risk:* Preserve schema-1/schema-2 guards and document downgrade removal steps before switching to older SKM binaries.

## Version Impact

| Component | Impact | Release | Rationale |
| --- | --- | --- | --- |
| skm | minor | skm-agent-plugins | Adds `delivery` policy on `kind: bundle`, global bundle support, `bundle_plugins` resolution, and unified bundle/plugin delivery; joins applied `0.11.0` candidate (baseline `0.10.0`) or re-reserves `0.12.0` if `0.11.0` publishes first. |

## Memory Impact

Status: pending

Rationale: Backlog specification only. When this spec enters `development` and reaches `done`, record the durable product decision that `kind: bundle` metapackages are the single public multi-skill concept with optional plugin delivery (plus the finalized `delivery` default and lockfile schema choice) in `workspace/agents/memory/decisions.md` and `workspace/agents/memory/changelog.md`.

## Open Questions

1. **Default `delivery` mode for existing `kind: bundle` entries without an explicit `delivery` field (Owner: user):**
   - *Default assumption:* `links` for existing manifests (explicit opt-in to `delivery: auto` to avoid unexpected native CLI invocations and consent prompts), vs. `auto` by default.
   - *Blocks:* Step 3 (`delivery` policy evaluation in `src/plugin/delivery.rs`).
2. **Global bundle lockfile schema strategy (Owner: user / implementer):**
   - *Alternatives:* Extend schema 2 compatibly if existing schema-2 readers ignore/guard new bundle fields safely, or introduce schema 3 for combined global bundle + plugin lockfiles.
   - *Blocks:* Step 2 (`src/plugin/lock.rs` and `src/installer.rs`).
3. **Companion `skills-yaml/registry` `bundle_plugins` schema approval (Owner: user / Registry repo):**
   - *Blocks:* Step 1 (`src/registry/plugin.rs` and `src/search.rs` parsing of `bundle_plugins`).

## Evidence and Lifecycle Events

- **2026-12-22:** User decided to keep `kind: bundle` metapackages as the single public multi-skill concept with plugin delivery as an optional metapackage feature.
- **2026-12-22:** Codex (`gpt-6.3-astra`) completed a read-only architectural review against `development` (`bd91194`), returning *Viable with changes* with findings R1–R8, all incorporated into this backlog spec.
- **Pending:** Independent review of this planning artifact, `task workspace:check` / `task versions:check` validation, resolution of Open Questions 1–3, and transition to `development`.
