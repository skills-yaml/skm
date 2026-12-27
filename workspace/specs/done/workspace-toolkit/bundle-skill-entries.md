# Bundle Entries in the Skills List

## Status

State: done

Primary feature: `workspace-toolkit`

Status rationale: PR #93 integrated SKM 0.10.0 into remote `development` at `3a2e359` on 2026-12-02, and `main` contains the same revision. Push CI runs `46915527068` (development) and `46916734202` (main) passed. Final review on 2026-12-27 found supporting evidence at `3a2e359` for all 12 criteria; acceptance, documentation, versions and memory are reconciled. Production 0.10.0 was published on 2026-12-15 by run `46916733394` after four-platform qualification `46917422101`.

## Problem and Evidence

At baseline `68568ea`, `skm add <ns>/<bundle> --kind bundle --yes` expands the
bundle into individual `SkillSpec` entries in `skills.yaml` (`src/bundle.rs:320-332`).
The bundle identity is lost after the add. Consequences:

- `skm skill upgrade --all` cannot detect when the published bundle gains new
  members — it only iterates existing `config.skills` pins
  (`src/version_manager.rs:408+`).
- `skm skill outdated` has the same blind spot.
- Re-running `skm add --kind bundle` is the only way to pick up membership
  changes, and it requires the user to remember the bundle name.
- The lockfile (`skills.lock.yaml`) records only unpacked members, so `skm check`
  cannot detect bundle membership drift.

The registry format already supports schema-2 bundles
(`skills/<ns>/manifest.yaml` `bundles:` map). The project manifest should mirror
that: a bundle is a single declarative entry that resolves at install time.

## Goals, Consumers, and Scope

- Add an optional `kind` field to `SkillSpec` in `skills.yaml`. `kind: skill`
  (default, omitted for backward compatibility) is the existing behavior.
  `kind: bundle` declares a registry-published bundle as a single entry.
- At resolve/install time, expand bundle entries into their members plus
  transitive same-registry dependencies, exactly as `bundle::prepare` does today.
  The `skills.yaml` entry itself is never rewritten to unpack members.
- The lockfile records both the bundle entry and its resolved member skills, so
  `skm check` can detect both version drift and membership drift.
- `skm add --kind bundle` writes a `kind: bundle` entry instead of unpacking.
  Repeating the same add is a no-op.
- `skm remove <bundle-name>` removes the bundle entry and unlinks all resolved
  members.
- `skm skill outdated` / `skm skill upgrade` re-resolve bundle entries against
  the refreshed registry and report/apply membership and version changes.
- `skm list` shows bundle entries with their resolved member count.

Consumers are CLI users who want to track a published bundle as a unit, scripts
that need deterministic bundle tracking in the manifest, and CI (`skm check`)
that needs to detect bundle drift.

Non-goals: bump the registry schema or remove its legacy projection; change toolkit bundles (`bundles:` key
in `skills.yaml` remains toolkit-only); support local-path bundles; support
global bundle entries; change search behavior; unpack bundles in the manifest.

## Configuration Contract

```yaml
skills:
  - name: workspace/fix-bug          # kind omitted = skill (backward compatible)
    version: 0.5.1
    source: default
  - name: workspace/all-workspace-skills   # kind: bundle — stays as one entry
    kind: bundle
    version: latest                 # bundle version alias or exact
    source: default
```

`SkillSpec` gains:

```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub kind: Option<String>,   // "skill" (default) or "bundle"
```

Validation:

- `kind` must be `skill` or `bundle`. Other values are rejected at load time.
- `kind: bundle` requires `source` (registry name); `path` is mutually exclusive
  with `kind: bundle`.
- Bundle names must pass `validate_skill_name` and have exactly
  `namespace/name` form.
- Only schema-2 namespace manifests can provide bundles; a schema-1 namespace
  with a `kind: bundle` entry fails at resolve time with an actionable error.

## Resolution Contract

`linker::resolve_skill_dependency_closure` gains a branch: for `kind: bundle`
entries, read the registry's `skills/<ns>/manifest.yaml`, look up the bundle in
`bundles:`, and produce `SkillSpec` entries for each member package (with the
manifest's exact pinned version and the bundle's source). Then expand the normal
dependency closure over those members. The original bundle entry is preserved in
the returned list alongside its resolved members (marked so the lockfile can
distinguish them).

Equivalently, introduce a `ResolvedEntry` enum:

```rust
enum ResolvedEntry {
    Skill(SkillSpec),                              // kind: skill or local path
    Bundle { spec: SkillSpec, members: Vec<SkillSpec> }, // kind: bundle + resolved members
}
```

All consumers (install, list, check, remove, upgrade) iterate resolved entries;
bundle members participate in linking, target uniqueness, and symlink validation
exactly as today.

### Published bundle history model

Schema-2 publishers may add `bundle_versions: {bundle-id: {release: {member: version}}}`.
Release keys and member versions are exact numeric semantic versions. Each history
is nonempty and identifies a current bundle; the greatest numeric release must
exactly match its legacy `bundles` membership and `packages` versions. Historical
members need not remain in current `packages`, but their exact source directories
must remain available and pass ordinary path, integrity and dependency checks.
Publishers retain the existing fields for older readers. Alias/default selects
the greatest release; a legacy bundle without history retains alias behavior and
rejects exact selectors with an actionable missing-history error. Invalid history
or an inconsistent latest projection is rejected before installation.

## Lockfile Contract

`skills.lock.yaml` `kind: skills` locks gain a `bundles` section alongside
`skills:`:

```yaml
schema_version: 1
kind: skills
project: my-project
agents: [codex]
bundles:
  - name: workspace/all-workspace-skills
    version: latest              # as declared in skills.yaml
    source: default
    resolved_version: 1.0.0     # omitted for legacy unversioned bundles
    members:                     # resolved at install time
      - name: workspace/fix-bug
        version: 0.5.1
      - name: workspace/write-spec
        version: 0.7.1
skills:
  - name: workspace/fix-bug     # unpacked members also listed for link verification
    version: 0.5.1
    source: default
outputs: [...]
```

`skm check` recomputes the bundle resolution and fails if:
- the bundle's resolved members differ from the lockfile's recorded members
  (membership drift), or
- any member's resolved version differs (version drift), or
- the selected published release differs, even when members are identical.
Exact pins remain stable against unrelated newer releases but detect changes to
the selected release's resolved members.

## Command Behavior

| Command | Bundle entry behavior |
| --- | --- |
| `skm add <ns>/<bundle> --kind bundle --yes` | Writes `{name, kind: bundle, version, source}` to `skills:`. Does not unpack. Idempotent. |
| `skm install` | Resolves bundle entries → members, links all, writes lockfile with bundle + members. |
| `skm list` | Shows `workspace/all-workspace-skills (bundle, 20 members)` with link status. |
| `skm check` | Verifies bundle membership + member versions + all symlinks. |
| `skm remove <bundle>` | Removes the bundle entry, unlinks all resolved members. |
| `skm skill outdated` | For bundle entries, re-resolves from cache; reports new members and version changes. |
| `skm skill upgrade <bundle>` / `--all` | Re-resolves bundle, updates lockfile members. Manifest entry unchanged (still `kind: bundle`). |
| `skm skill use <bundle>@<version>` | Changes the bundle entry's version pin. |

## Compatibility and Risks

- Fully backward compatible: existing `skills.yaml` files without `kind` parse
  identically (`kind` defaults to `None` → treated as `skill`).
- Existing unpacked bundle members in `skills.yaml` continue to work as ordinary
  skills. A project can mix unpacked skills and bundle entries.
- If a bundle entry and an unpacked member resolve to the same skill name, the
  pins must be compatible (same version/source) or resolution fails.
- `skm add --kind bundle` on a project that already has unpacked members of the
  same bundle: detects overlap, keeps existing pins if compatible, writes the
  bundle entry alongside.
- No new runtime dependencies.

## Acceptance Criteria

1. `skills.yaml` with a `kind: bundle` entry parses and validates; invalid `kind`
   values are rejected.
2. `skm install` resolves the bundle, links all members, writes a lockfile with
   both `bundles:` and resolved `skills:` sections.
3. `skm check` passes after install and fails when the registry bundle gains a
   new member (membership drift) or a member publishes a new version.
4. `skm add --kind bundle --yes` writes a single bundle entry, does not unpack;
   repeating is a no-op.
5. `skm remove <bundle>` removes the entry and unlinks members.
6. `skm skill outdated` reports new bundle members after `skm cache refresh`.
7. `skm skill upgrade --all` updates the lockfile for changed alias bundles without
   rewriting the manifest's bundle entry; exact pins remain pinned, with guidance
   to use `skill use` for a newer release.
8. Existing skills-only projects (no `kind: bundle`) are unaffected; all current
   tests pass unchanged or with minimal adaptation.
9. `task check` and `task test` pass.
10. Exact `skill use bundle@X.Y.Z` atomically changes the manifest, links and lock;
    aliases select the greatest numeric release. `outdated` reports newer releases
    and member differences. Missing, invalid or inconsistent history fails safely.
11. Historical membership and versions resolve through normal dependency, path and
    integrity validation; rollback, shared ownership and dry-run remain safe.
12. Legacy schema-2 bundles and old locks continue to work; lock drift distinguishes
    the selected release even when its member set is unchanged.

## Affected Areas

- `src/config.rs`: `SkillSpec.kind` field, validation.
- `src/linker.rs`: bundle resolution in dependency closure; `ResolvedEntry`.
- `src/bundle.rs`: write bundle entry instead of unpacking; resolve members at
  plan time.
- `src/installer.rs`: lockfile `bundles` section; plan includes bundle members.
- `src/main.rs`: add routing, list/check display, remove.
- `src/version_manager.rs`: outdated/upgrade/use for bundle entries and release guidance.
- `src/search.rs`: aligned namespace-manifest size boundary without output changes.
- `src/remover.rs`: remove bundle entry + members.
- `README.md`, `workspace/docs/registry-format.md`: documentation.
- Tests in each affected module.

## Version Impact

| Component | Impact | Release | Rationale |
| --- | --- | --- | --- |
| skm | minor | skm-global-user-installation | Adds `kind: bundle` to the public skills.yaml contract; backward-compatible minor addition at 0.y.z, sharing the 0.10.0 release. |

## Memory Impact

Status: updated

Rationale: Prior result recorded in workspace/agents/memory/decisions.md and
workspace/agents/memory/changelog.md on 2026-11-10: registry bundles are
first-class `kind: bundle` entries in skills.yaml, resolved at install time,
with the lockfile tracking both bundle and members.

The exact published-version decision is recorded in decisions.md and changelog.md on 2026-11-26. Final acceptance added no further durable decision for this spec.

## Local final-review evidence

Reviewed `8e639d1252f28f76ef038882e8ccbebbe72521b8`, integrated at `4a8523e`,
fixes stale parsed manifest snapshots in named and aggregate bundle upgrades;
`bundle_upgrades_validate_the_parsed_manifest_before_writes` covers concurrent
edits, previews and unchanged success. Reviewed `489d5ac816165756b944efaa881f3fb45b4826f1`,
integrated at `bb4848f`, prevents cancellation or unchanged standalone pins
from rewriting an existing project lock; `tests/bundle_upgrade_cancellation.rs`
covers cancellation and successful synchronization. Reviewed
`33e56f39040e084ad003f8900838f62e8305f1d3`, integrated at `04cd30e`, rechecks
project bundle removal manifest, lock, link snapshots and target parents after
confirmation; `tests/bundle_maintenance.rs` exercises concurrent changes and
path substitutions. The respective focused bundle and aggregate gates passed;
local peer integration runs native gates. The final combined review
is recorded below.

## Final acceptance record (2026-12-27)

Reviewed revision: `3a2e359e71e83f342e21cdcded73fecfb22eda5d`, the PR #93 merge
commit. Its tree is identical to PR head `60a113d`. The review was done by an AI
agent working on this closure that did not author the 0.10.0 implementation. It
read the cited tests and source, ran the gates and ran separate CLI smokes.
PR #93 has no GitHub review. The approval on the
local peer board does not cover this spec: its contract revision matches only the
global installation spec at `60a113d`. The whole-spec review is this one.

Results at `3a2e359`:

- Fresh detached checkout: `task check` passed; `task test` passed with 262 Rust
  tests, 0 failures, plus the workspace, version and coordination validator tests.
- CI runs `46915527068` and `46916734202` each passed `task check`, `task test`
  (262 tests) and `task build`.
- CLI smoke with the 0.10.0 binary, an isolated home and a local Git registry:
  62 checks, 0 failures. The rows below call this the smoke. One assertion of an
  earlier run was corrected first: it had expected a normalized path string.
- `prod-latest` points at this revision. All nine assets are present; the four
  archives match both their `.sha256` files and the hashes and sizes in
  `skm-release.json`, which declares version 0.10.0 and this commit.

| Criterion | Evidence at `3a2e359` | Verdict |
| --- | --- | --- |
| 1 | `skill_kind_defaults_to_none_and_validates`, `bundle_entry_round_trips_through_yaml` and `load_rejects_invalid_bundle_entries` (unknown kind, missing source, bad name, `path`). | met |
| 2 | `resolve_entries_expands_bundle_entries_to_members` includes the transitive member. `versioned_bundles_resolve_history_and_preserve_exact_pins` and `clean_preserves_bundle_members_and_removal_preserves_other_owners` read the installed links and lock. Smoke: install links the member and writes both `bundles:` and `skills:`. | met |
| 3 | `refreshed_bundle_drift_is_reported_and_upgrade_reconciles_lock_and_links` passes check after install and fails after a combined change. Smoke separates the causes: check fails for a new member alone and for a new member version alone. | met |
| 4 | `add_routes_skills_and_bundles_from_one_registry` and smoke: one `kind: bundle` entry, no links, no lock; a repeat leaves the manifest bytes unchanged. `add_rejects_skill_bundle_id_collision_before_writes` exercises explicit `--kind bundle`. | met |
| 5 | `clean_preserves_bundle_members_and_removal_preserves_other_owners` and `removal_uses_installed_members_even_after_registry_drift`; smoke removes both members and keeps a standalone skill. | met |
| 6 | `refreshed_bundle_drift_is_reported_and_upgrade_reconciles_lock_and_links` asserts `added acme/beta@1.0.0` after `cache refresh`; smoke repeats it. | met |
| 7 | `bundle_upgrades_validate_the_parsed_manifest_before_writes` runs `--all` and compares manifest bytes and the changed lock. `versioned_bundles_resolve_history_and_preserve_exact_pins` keeps an exact pin through `--all`, and `outdated_compares_selected_pin_to_latest_even_if_lock_is_latest` asserts the `skill use` guidance. Smoke: `upgrade --all` keeps the alias manifest byte-identical, and pinned upgrade output also names `skill use`. | met |
| 8 | `ordinary_install_previews_links_and_lock_then_repeats_without_changes`, `bulk_upgrade_previews_and_updates_all_exact_pins` and `skills_only_outdated_ignores_invalid_bundle_lock`; omitted `kind` parses as a skill in `skill_kind_defaults_to_none_and_validates`; the full 262-test suite passes. | met |
| 9 | Fresh `task check` and `task test` at `3a2e359` and both push CI runs, listed above. | met |
| 10 | `versioned_bundles_resolve_history_and_preserve_exact_pins` (1.10.0 selected over 1.9.0, exact switch updates manifest, links and lock, outdated shows release and members); `pinned_switch_preserves_shared_links_and_rolls_back_on_collision`; `release_drift_and_bad_history_fail_safely`; `legacy_bundle_exact_selection_requires_published_history`; `versioned_bundle_history_rejects_invalid_releases_and_projections` and `versioned_bundle_history_rejects_duplicate_keys_at_every_depth`. | met |
| 11 | The exact 1.9.0 switch links a member absent from current `packages` together with its dependency. `rejects_registry_version_symlinks_that_escape_or_replace_exact_versions` covers source paths; `bundle_member_replacement_rolls_back_removed_links_and_lock_on_failure` and the pinned-switch collision cover rollback and shared links; `retained_cache_symlink_escape_is_not_accepted_as_owned_bundle_link` covers ownership; the versioned test asserts an unchanged dry-run. | met |
| 12 | The bundle fixtures without `bundle_versions` install, check, upgrade and remove. `release_drift_and_bad_history_fail_safely` fails check when only the release changes from 1.0.0 to 1.1.0 with the same member. Smoke: a lock without the release field for a history-bearing bundle is reported stale with `run skm install`, and reinstalling repairs it. | met |

No runtime defect was found.

Later development is separate evidence. `development` at `bd91194` is 0.11.0 and
differs from `3a2e359` in 33 files under `src/` and `tests/`. The gates run on the
commit that carries this record validate that 0.11.0 tree and these documents;
they are not used as proof for any row above.

Residual limits: The global-home, bundle and command-contract integration suites are
Unix-only (`cfg(unix)`), so those scenarios were not run natively on Windows. Qualification
`46917422101` ran on Windows but covers release self-update. No criterion requires
native Windows execution, so this is a stated limit, not an acceptance gap.

Observation, not a defect: `skill upgrade --all` counts only skills, so it can print
`Upgraded 0 skill(s).` when it changed only a bundle.

## Validation Gates

Run focused bundle, registry-format and maintenance tests, `task versions:check`,
then `task check` and `task test` on the candidate. Independent exact-candidate
review is required for the public schema and data-integrity changes.
