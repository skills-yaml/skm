# Unify Bundle Handling into the Skills List

## Status

State: done

Primary feature: `workspace-toolkit`

Status rationale: PR #93 integrated SKM 0.10.0 into remote `development` at `3a2e359` on 2026-12-02, and `main` contains the same revision. Push CI runs `46915527068` (development) and `46916734202` (main) passed. Final review on 2026-12-27 found supporting evidence at `3a2e359` for all 13 criteria; acceptance, documentation, versions and memory are reconciled. Production 0.10.0 was published on 2026-12-15 by run `46916733394` after four-platform qualification `46917422101`.

## Problem and Evidence

At the current branch state, bundles have two parallel code paths:

1. **Manifest path** (new): `kind: bundle` entries in `skills.yaml`, resolved by
   `linker::resolve_entries` during `install`/`check`/`list`.
2. **Dedicated path** (legacy): `src/bundle.rs` (1301 lines) with its own
   `prepare`/`apply` transaction, invoked from `main.rs::add_registry_item` when
   `--kind bundle` or auto-detected. It writes the `kind: bundle` entry AND links
   members in one bundle-specific transaction with its own rollback journal
   (`src/bundle.rs:646-754`).

This duplication means:

- Two transaction implementations (installer.rs vs bundle.rs) that must stay in
  sync for rollback safety.
- Bundle add has special flags (`--dry-run`, `--json` scoped to bundles) that
  duplicate what `install --dry-run`/`--json` already do.
- `skm add --kind bundle` links immediately, while `kind: bundle` entries added
  manually to `skills.yaml` only link on `skm install` — inconsistent UX.
- `src/bundle.rs` is 1301 lines, mostly transaction/registry-cache logic that
  duplicates `installer.rs` and `search.rs`.

## Goals, Consumers, and Scope

- **One add path**: `skm add <id>` auto-detects skill vs bundle in the selected
  registry. For either kind, it writes the entry (`{name, kind, version, source}`)
  to `skills.yaml` — no linking, no separate transaction. The user then runs
  `skm install` to link, exactly like any other entry.
- **Remove `src/bundle.rs`** entirely. Namespace-manifest reading
  (`resolve_bundle_members_with`) already lives in `linker.rs`; delete the
  bundle-specific prepare/apply/transaction/registry-root code.
- **Simplify `add` CLI**: `--dry-run` and `--json` become generic manifest
  previews (not bundle-specific). `skm add <id>` writes the entry, shows the
  plan, asks confirmation (or `--yes`). `--dry-run` previews the manifest change
  without writing. `--json` emits the planned entry as JSON.
- **Keep `--kind skill|bundle`** as an explicit disambiguator when a registry
  publishes both with the same ID (the ambiguity error stays).
- **Keep the `--global` bundle rejection**: `skm add --global <bundle>` remains
  rejected ("published bundles can only be added to a project").
- **Search output** suggests `skm add <id> --source <r>` for an unambiguous
  bundle ID (auto-detected). When the same registry publishes a skill and a
  bundle with that ID, the bundle suggestion includes `--kind bundle` to
  disambiguate it. The JSON `apply_command` uses the corresponding add command
  followed by `--yes && skm install --yes` since add no longer links. The JSON
  `kind: "bundle"` field stays.
- **`skm remove <bundle-name>`** removes the `kind: bundle` entry and unlinks all
  resolved members, but does NOT unlink members that are also declared as
  standalone skill entries in the remaining config. The existing `remover.rs`
  flow needs bundle support: resolve entries via `resolve_entries`, unlink every
  member, then sync the lockfile.
- **`skm install`** resolves bundle entries via `resolve_entries`, links all
  members, writes the lockfile with `bundles:` + `skills:` sections in one
  transaction (already implemented by bundle-skill-entries.md).
- **`skm skill outdated`/`upgrade`**: bundle entries are handled by re-resolving
  from cache via `resolve_entries`. `skm check`/`verify_lock` is the primary
  drift detector (membership + version); `outdated`/`upgrade` report per-member
  version changes for bundle entries and can detect new members after
  `skm cache refresh`. `skm skill use <bundle>@<version>` changes the bundle
  entry's version pin.
- **`skm clean symlinks`** expands bundle entries via `resolve_entries` when
  collecting known skill names so bundle member symlinks are not classified as
  orphaned.

Consumers are CLI users and scripts. **Breaking change**: `skm add` (skill or
bundle) no longer links immediately — every `skm add` must be followed by
`skm install`. Scripts that chain `add --yes` and expect links must add
`skm install --yes` after. After upgrading, run `skm install` once before
`skm check` (the lockfile may be stale between add and install).

Non-goals: change the registry format; change `skm search` result content
(bundles still listed); change toolkit bundles (`bundles:` key in skills.yaml
remains toolkit-only); change the lockfile schema; remove `--kind` flag entirely
(it stays for collision disambiguation); support global bundle entries.

## Command Behavior After

| Command | Before (dedicated path) | After (unified) |
| --- | --- | --- |
| `skm add acme/starter --source local` | Auto-detects bundle, runs bundle.rs transaction, writes entry + links | Writes `{kind: bundle}` entry to skills.yaml, shows plan, prompts/`--yes`. No linking. |
| `skm add acme/alpha --source local` | Writes skill entry + links immediately | Writes skill entry, shows plan, prompts/`--yes`. No linking. |
| `skm add acme/starter --kind bundle --yes` | Bundle transaction with rollback | Same as auto-detect: writes entry, no linking. |
| `skm add acme/starter --dry-run` | Bundle preview (no writes) | Manifest preview (no writes). Same UX, now also works for skills. |
| `skm install` | Links skills; bundle links done separately by add | Links all entries via resolve_entries (skills + bundle members). One transaction. |
| `skm remove acme/starter` | Removes unpacked members (old) / errors on kind:bundle entry (current branch) | Removes the `kind: bundle` entry + unlinks resolved members (except shared standalone entries). Updates lockfile. |
| `skm check` | Verifies bundle entries via resolve_entries + verify_lock (already works) | Same. Detects membership drift and version drift. |
| `skm clean symlinks --orphaned` | Would delete bundle member symlinks as "orphaned" | Expands bundles via resolve_entries; bundle members are known, not orphaned. |
| `skm skill outdated` | Hard error on pinned bundle; silently skips latest bundle | Re-resolves bundle entries; reports member version changes and new members. |

## Migration and Compatibility

- Existing `skills.yaml` files with unpacked bundle members (pre-0.10 behavior)
  are fully supported — they are ordinary skill entries. No migration needed.
- Existing `skills.yaml` files with `kind: bundle` entries work via
  `resolve_entries`.
- **Breaking**: `skm add` no longer links. All scripts doing `skm add ... --yes`
  must append `skm install --yes`.
- After upgrading the binary, run `skm install` once before `skm check` —
  the lockfile may be stale relative to the manifest.
- `skm add --kind bundle` still parses but no longer triggers a separate
  transaction.
- Idempotent re-add: `skm add <bundle> --yes` when a `kind: bundle` entry with
  the same name/source already exists is a no-op (reports "already present"),
  preserving the previous spec's idempotency contract.
- The lockfile retains its existing schema and `bundles:` section; the linked
  bundle-skill-entries spec adds optional resolved release metadata. After `skm remove <bundle>`, the lockfile's
  `bundles:` section no longer contains that bundle.

## Implementation Plan

1. **linker.rs**: no changes needed (resolve_entries already expands bundles).
   Ensure `resolve_bundle_members_with` handles all registry resolution paths.
2. **main.rs add path**: unify `add_registry_item` — remove the bundle branch
   that calls `bundle::add`. For both skill and bundle, write the entry via
   `add_skill_with_confirmation` (extended to accept `kind`). Make `--dry-run`
   and `--json` generic preview flags. Keep `--kind` for disambiguation. Keep
   `--global` bundle rejection.
3. **main.rs add_skill_with_confirmation**: accept `kind: Option<String>`;
   idempotent no-op when the same entry (name + kind + source) already exists.
   Remove the immediate link loop — add only writes the manifest entry.
4. **remover.rs**: resolve entries via `resolve_entries`; for a bundle entry,
   unlink all resolved members except those still declared as standalone
   entries; remove the entry; sync lockfile.
5. **cleaner.rs**: expand bundle entries via `resolve_entries` in
   `collect_known_skill_names` so member symlinks are not orphaned.
6. **version_manager.rs**: handle `kind: bundle` entries in
   `show_outdated`/`upgrade_all`/`use_version` by re-resolving via
   `resolve_entries` and comparing member versions.
7. **search.rs**: omit `--kind bundle` from unambiguous bundle add suggestions;
   retain it for same-registry skill/bundle ID collisions. Change JSON
   `apply_command` to include `skm install --yes`.
8. **Delete src/bundle.rs** and remove `mod bundle;` from main.rs.
9. **installer.rs**: verify it already handles bundles correctly (it does via
   resolve_entries); no changes expected.
10. **Tests**: delete bundle.rs tests; add equivalent tests at add/install/
    remove/check/clean level for bundle entries.
11. **README.md**: update add documentation.

## Affected Areas

- `src/bundle.rs`: **delete entirely**.
- `src/main.rs`: unify `add_registry_item`; remove bundle branch and
  `mod bundle;`; make `--dry-run`/`--json` generic on `add`.
- `src/search.rs`: change bundle add suggestion and JSON apply_command.
- `src/remover.rs`: bundle-aware removal (resolve entries, unlink members,
  skip shared standalone entries, sync lockfile).
- `src/cleaner.rs`: expand bundle entries when collecting known skill names.
- `src/version_manager.rs`: bundle handling in outdated/upgrade/use.
- `src/installer.rs`: already handles bundles; verify only.
- `src/linker.rs`: already has resolve_entries; may need minor adjustments.
- Tests: delete bundle.rs tests, add unified-path tests.
- README.md: update add documentation.

## Local final-review evidence

A same-registry skill/bundle collision produced an ambiguous search apply
command. Reviewed `33669ac7efc18a311d4bc352f22204c41ef33104`, integrated at
`cc5de87`, adds `--kind bundle` for that collision before result limiting; tests
cover executable suggestions, text, JSON and other registries. Reviewed wording
`983e921eb41f1ad2f09730913b15e798f40643ab`, integrated at `2282ca3`, records
the same contract. Reviewed `8e639d1` → `4a8523e` protects the parsed bundle
upgrade manifest; `489d5ac` → `bb4848f` avoids lock synchronization on cancelled
version changes; and `33e56f3` → `04cd30e` revalidates removal snapshots after
confirmation. Focused bundle, registry-format and cache checks and aggregate
checks passed on their respective candidates; local integration ran native
gates. The final combined review is recorded below.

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
| 1 | `add_routes_skills_and_bundles_from_one_registry` (one bundle entry, no link) and `plain_local_registry_add_then_install_uses_same_source` (install then links the member). Smoke confirms no agent directory or lock exists until install. | met |
| 2 | `add_routes_skills_and_bundles_from_one_registry` adds a skill without linking; `project_registry_override_and_selected_default_drive_new_additions` adds and then installs a registry skill; smoke repeats both steps. | met |
| 3 | The file is absent and `src/` has no `mod bundle` or `bundle::`. `task check` passes `cargo check` and Clippy with `-D warnings`. With the four `allow(dead_code)` attributes in `config_manager.rs` removed in a scratch copy, `cargo check` reports only `get_registries_cache_dir` and `is_first_time`; both carried the attribute at baseline `68568ea` and neither concerns bundles, so the removal left no dead code. | met |
| 4 | `clean_preserves_bundle_members_and_removal_preserves_other_owners` (standalone and other-bundle owners keep their links; the lock drops only the removed bundle); `removal_uses_installed_members_even_after_registry_drift`; `unexpected_bundle_link_blocks_removal_before_manifest_or_lock_changes`; the `remove_rejects_*` concurrent-change tests; smoke. | met |
| 5 | `refreshed_bundle_drift_is_reported_and_upgrade_reconciles_lock_and_links`; smoke fails check separately for membership-only and version-only drift. | met |
| 6 | `add_rejects_skill_bundle_id_collision_before_writes` rejects the ambiguous ID and accepts each explicit kind; smoke repeats it through the CLI. | met |
| 7 | `bundle_suggestions_only_disambiguate_same_registry_collisions` and `search_suggestions_disambiguate_colliding_bundle_and_remain_executable`, which runs the suggested `apply_command`; smoke checks the unambiguous form. | met |
| 8 | `add_routes_skills_and_bundles_from_one_registry` and `relative_git_registry_paths_survive_repeated_add_and_install` compare manifest bytes; smoke also sees `already present`. | met |
| 9 | `add_routes_skills_and_bundles_from_one_registry` previews a skill with `--dry-run` and `--json` and compares manifest bytes; `skill_json_preview_contains_planned_entry` checks the payload; smoke parses the CLI JSON and finds the project unchanged. | met |
| 10 | `add_routes_skills_and_bundles_from_one_registry` rejects an auto-detected global bundle; smoke rejects it with and without `--kind bundle` and finds the user manifest unchanged. | met |
| 11 | `clean_preserves_bundle_members_and_removal_preserves_other_owners` and `clean_keeps_installed_members_after_cached_bundle_changes` list a stray link but no bundle member. | met |
| 12 | `refreshed_bundle_drift_is_reported_and_upgrade_reconciles_lock_and_links` asserts both `acme/alpha: 1.0.0 -> 1.1.0` and `added acme/beta@1.0.0` after refresh. | met |
| 13 | Fresh `task check` and `task test` at `3a2e359` and both push CI runs, listed above. | met |

No runtime defect was found. One documentation mismatch was corrected with this
record: `README.md` still said that `add` refreshes an existing skills lockfile. That
sentence predates the unified path; `add` writes only the manifest, as specified.

Later development is separate evidence. `development` at `bd91194` is 0.11.0 and
differs from `3a2e359` in 33 files under `src/` and `tests/`. The gates run on the
commit that carries this record validate that 0.11.0 tree and these documents;
they are not used as proof for any row above.

Residual limits: The global-home, bundle and command-contract integration suites are
Unix-only (`cfg(unix)`), so those scenarios were not run natively on Windows. Qualification
`46917422101` ran on Windows but covers release self-update. No criterion requires
native Windows execution, so this is a stated limit, not an acceptance gap.

## Validation Gates

- `task check` passes (fmt, clippy -D warnings, cargo check, workspace/versions/
  coordination gates).
- `task test` passes — all existing tests adapted plus new tests for the
  unified path.
- Deterministic fixture tests for: bundle add writes entry (no links), install
  links members, remove unlinks members, clean does not orphan members,
  outdated detects bundle drift, idempotent re-add.
- Manual smoke: `skm add <bundle> --yes` then `skm install --yes` then
  `skm check` in a temp project with a local registry.

## Risks

- **Breaking change for scripts**: `skm add` no longer links. Mitigation:
  documented in Migration; README updated; the intermediate state (entry in
  manifest, not linked) is expected — `skm check` failing until `skm install`
  is by design.
- **Add→install intermediate state**: after `skm add`, the manifest has an entry
  with no links and a stale lockfile. `skm check` fails with "stale lockfile"
  until `skm install` runs. This is intentional; installer's transaction
  provides rollback safety during install.
- **Shared members**: a bundle member that is also a standalone skill entry must
  not be unlinked when the bundle is removed. Remover must check the remaining
  config.
- **Old bundle.rs transaction vs new model**: old path had its own rollback
  journal for the combined manifest-write + link operation. New model splits
  this: add writes only the manifest (single-file write with changed-file
  detection), install has its own transaction. Net atomicity is equal or better.
- **Lockfile sync ordering**: after remove, `sync_existing_lock` errors if
  links are incomplete; remover must unlink before syncing.

## Acceptance Criteria

1. `skm add <bundle-id> --yes` writes a single `kind: bundle` entry to
   skills.yaml and does NOT create symlinks. `skm install --yes` then links all
   members.
2. `skm add <skill-id> --yes` writes a skill entry and does NOT link. `skm
   install` links it.
3. `src/bundle.rs` is deleted; `cargo check` passes with no dead code.
4. `skm remove <bundle-id>` removes the entry and all member symlinks, updates
   the lockfile `bundles:` section, and does NOT unlink members still declared
   as standalone skills.
5. `skm check` passes after install with bundle entries; detects membership
   drift (new bundle member) and version drift (member version change).
6. `skm add --kind bundle` and `--kind skill` still work for disambiguation.
7. Bundle search results suggest `skm add <id> --source <r>` without
   `--kind bundle` for an unambiguous ID; when the same registry publishes a
   skill and bundle with that ID, the bundle suggestion includes `--kind bundle`.
   JSON `apply_command` uses the corresponding add command and includes
   `skm install --yes`.
8. `skm add <bundle> --yes` twice is a no-op (idempotent).
9. `skm add <skill> --dry-run` and `--json` preview the manifest change without
   writing.
10. `skm add --global <bundle>` is rejected.
11. `skm clean symlinks --all --dry-run` does not report bundle members as
    orphaned.
12. `skm skill outdated` on a bundle entry reports member version changes and
    new members after `skm cache refresh`.
13. `task check` and `task test` pass.

## Version Impact

| Component | Impact | Release | Rationale |
| --- | --- | --- | --- |
| skm | minor | skm-global-user-installation | Behavioral change: add no longer links, bundle path unified, bundle.rs removed. Per this repo's 0.y.z convention (versioning.md), minor covers incompatible pre-1.0 changes. Shares the 0.10.0 release (Cargo.toml already 0.10.0). |

## Memory Impact

Status: updated

Rationale: Unified bundle handling is recorded in
`workspace/agents/memory/decisions.md` and `workspace/agents/memory/changelog.md`
on 2026-12-27: `src/bundle.rs` is removed, `add` writes manifest entries only, and
`install` links everything.
