# Global User Configuration and Skill Installation

## Status

State: done

Primary feature: `configuration`

Status rationale: PR #93 integrated SKM 0.10.0 into remote `development` at `3a2e359` on 2026-12-02, and `main` contains the same revision. Push CI runs `46915527068` (development) and `46916734202` (main) passed. Final review on 2026-12-27 found supporting evidence at `3a2e359` for AC1-AC7; acceptance, documentation, versions and memory are reconciled. Production 0.10.0 was published on 2026-12-15 by run `46916733394` after four-platform qualification `46917422101`.

## Problem and Evidence

SKM supports global agent link destinations, but its ordinary skill commands
still use `skills.yaml` in the current directory, including with `--global`.
Users therefore need a dedicated directory and must remember to run global
maintenance there. Global settings and caches also use separate OS directories.

At repository baseline `68568ea`, `src/config_manager.rs` uses
`dirs::config_dir()/skm/config.yaml` and `dirs::cache_dir()/skm`;
`src/linker.rs` independently resolves registries under `~/.cache/skm/registries`,
which can differ from the OS cache location when XDG or platform defaults vary.
`src/main.rs` selects the current directory's manifest before dispatch;
`src/config_editor.rs` treats `config --global` as base settings;
`src/installer.rs` already supports global links without a project lockfile.
Startup currently prints initialization messages and exempts install previews
from machine-state initialization.

This is a follow-up to the completed
[global environment specification](../../done/configuration/global-env-auto-config.md)
and [configuration management specification](../../done/configuration/config-management.md).
Preserve those historical records. Existing compiled agent destinations and
shared-target deduplication remain defined by the
[agent integration specification](../../done/agents/agent-skill-directory-integration.md)
and [discoverable target specification](../../done/agents/install-discoverable-targets.md).

## Goals, Consumers, and Scope

- Give each OS user one discoverable SKM home, `~/.skm`, containing the shared
  cache, base settings, and a persistent global skill manifest.
- Silently bootstrap missing user state during ordinary command startup.
- Make global skill installation and maintenance independent of the working
  directory and install each declared skill for every selected global agent.
- Preserve project manifests, project installation, and existing linked sources
  while introducing the new paths.

Consumers are CLI users maintaining personal skills across repositories,
scripts using `--global`, and every supported agent selected in the global
manifest. Global means the current OS user, including root when run as root;
it does not mean all users on a machine.

Non-goals: change the default installation scope; merge project and global skill
lists; introduce a global lockfile, agent discovery rules, or new agent paths;
enable global published bundles or repository-local toolkits; change agent
precedence; redesign development-link registrations; add scheduled updates;
expand the scope to unrelated behavior. Governed instructions,
release workflows, and runtime dependencies need no changes for this proposal.

## User Home and Startup Contract

Resolve the current user's home through the existing platform-aware home
resolver, never from the working directory. On Windows this means the resolved
user profile home. Configuration/cache environment-directory overrides remain
relevant only for locating legacy data during migration.

```text
~/.skm/
  config.yaml       # Base settings: registries, default registry, update policy
  skills.yaml       # User-selected global agents and declared global skills
  cache/            # Shared cache used by project and global installations
    registries/
```

Base settings and the skill manifest retain separate ownership and their
existing YAML schemas. `config.yaml` retains `BaseConfig` defaults, subject to
legacy import below. Create a missing `skills.yaml` as a valid empty
`SkillsConfig`, without selecting agents or installing example skills:

```yaml
name: Global skills
agents: []
skills: []
```

For ordinary, successfully parsed command invocations, startup ensures these
directories and missing files exist. Successful bootstrap emits no stdout,
stderr, prompts, registry cloning, refreshes, or agent-link writes. Repeated or
concurrent startup must not truncate, replace, or reset existing user data.
Use create-if-absent publication with complete valid YAML, including races
where another process creates the same file first.

Preserve existing read-only preview guarantees: `--dry-run` and plan-only
`--json` operations do not bootstrap, migrate, fetch, or modify user state.
They may use empty defaults in memory when new user files are absent. Help,
version/identity probes, internal updater workers, and invalid CLI input do
not require bootstrap. Existing update notices remain a separate policy;
silence here concerns initialization messages, not unrelated command output.

Do not overwrite malformed YAML, a manifest symlink, or an unexpected file
type. An unusable home, unsafe path, invalid required document, or permission
failure must produce an actionable stderr error for commands needing that
state, rather than success with the wrong scope. Help and identity output
remain available. Existing valid manifests retain unknown publisher metadata.

## Scope and Command Contract

| Operation | Without `--global` | With `--global` |
| --- | --- | --- |
| `init` | Create/edit the current project manifest | Create/edit `~/.skm/skills.yaml`; select global agents and skills through the existing prompt flow |
| `install` | Read the project manifest; write project links and the existing lockfile | Read only the user manifest; install to all its selected global agent targets |
| `add` | Update the project manifest | Update the user manifest; install applies links |
| `remove` | Update the project manifest and project links | Update the user manifest and global links |
| `list` / `check` | Inspect project declarations and expected targets | Inspect user declarations and expected global targets |
| Manifest-backed `skill use`, `outdated`, and `upgrade` | Read/update project pins as today | Read/update user pins, independent of the current directory |
| `config get/set/unset/show/reset/validate` | Keep the existing project selection | Keep base-settings semantics, now at `~/.skm/config.yaml` |

`config --all` / `--paths` must continue distinguishing project configuration
from base settings. They must not imply that base settings contain installed
skills. The global skill manifest is edited through `init --global`, ordinary
global skill commands, or a text editor. Base registry-management commands
continue owning base settings; global installation resolves registry overrides
from the user manifest, then inherited base registries, never the current
project's registry map. Preserve historical source-less pin behavior.

A shared registry cache alias must also match the selected scope's effective
registry URL before its contents are trusted. An existing cache directory is
not sufficient evidence. Preserve the current effective Git fetch-URL comparison,
including URL rewrites and exact-byte semantics, from the completed
[cache refresh correction](../../done/registry/cache-refresh-url-rewrites.md).
Reject a same-alias cache from a different source before manifest/link writes
or refresh; do not silently consume it, repoint its origin, or delete it. Explain
the conflict and allow the user to choose a distinct registry alias. Apply the
same guard to canonical and legacy fallback entries and to registry-backed
global inspection/version operations.

Example workflow, valid from any directory:

```sh
skm init --global
skm add example/skill --global --yes
skm install --global --dry-run
skm install --global --yes
skm list --global
skm check --global
```

The example skill ID is illustrative. No new registry publication is required.
`init --global --non-interactive` must handle the empty bootstrap manifest
without a false already-exists failure, while retaining protections for an
existing populated manifest. Cancellation preserves existing contents.

The user manifest is the authoritative declarative record of global skill
selections: name, requested version, source or local path, and selected agents.
`add --global` persists the selected skill there without installing links;
`remove --global` removes its declaration only after successful unlinking.
`install --global` reconciles that declared set; it does not import the current
project's skills, discover arbitrary pre-existing links as owned skills, or
silently rewrite requested versions. Dependencies retain existing closure and
version rules; they need not become duplicate top-level declarations.

## Installation and Model Invariants

This is a filesystem ownership and representation change, using the current
Rust/Serde YAML models. It introduces no database, event API, or new schema
dialect. Distinguish the global manifest directory from the home used as the
root of global agent destinations.

| ID | Rule and concrete failure example | Owner / representation | Enforcement and consumers |
| --- | --- | --- | --- |
| I1 | One authoritative manifest per scope. Running global add inside another repository must not edit that repository. | CLI scope resolution; `SkillsConfig` at the selected path | Shared path selection used by main, wizard, remover, version manager, and global cleanup |
| I2 | Bootstrap only fills missing user state. A simultaneous startup must not replace customized registries or skills. | Config manager; base settings and user manifest | Safe file creation, validation, concurrent-startup tests |
| I3 | Every selected agent receives every resolved skill at its compiled global destination. Selecting Codex and Goose must not duplicate their shared `.agents/skills` write. | Linker; agent IDs and deduplicated target groups | Existing target resolver and installer; install/list/check tests |
| I4 | A successful global removal keeps declarations and managed links consistent. Install failure on the second target must not leave a partially applied installation. | Installer / mutation transaction; selected manifest plus managed links | Complete preflight, conflict detection, rollback, failure injection |
| I5 | Scope never depends on working directory. A relative local path in the global manifest resolves against `~/.skm`, not the invoking project. | Manifest/source resolver; existing `SkillSpec.path` | Normalize new `add --path` selections against their invocation directory before storing a stable global path; preserve project path rules |
| I6 | Cache migration does not destroy live sources or trust another registry. Existing symlinks must not become dangling, and a project's `default` cache must not supply a different global `default` registry. | Config manager / cache resolver; canonical cache and retained legacy sources | Both legacy-root discovery paths, effective-origin validation, non-destructive migration, refresh/install/check tests |

Validate skill names, registry names, agent IDs, final target-name collisions,
dependencies, and sources before applying links. Require at least one effective
target for a nonempty resolved skill set; empty selections must not claim
installation success. Agent detection may suggest choices during init, but
installation must honor the stored selection, including creating missing target
directories. Do not select all supported or detected agents automatically.

Reuse the existing compiled paths and direct-child link layout. Replace existing
symlinks only under current safety rules; never overwrite a real file/directory
or traverse an unsafe destination parent. Apply a prepared plan only while its
manifest and destinations still match the plan. Repeating a successful install
must be idempotent. Global checks verify each link's expected source, including
wrong-but-existing targets; existence alone is insufficient. Global install
must not write a project manifest, lockfile, or agent directory.

## Compatibility, Migration, and Recovery

- Import a valid legacy base settings document into `~/.skm/config.yaml` only
  when the new file is absent. Preserve values and opaque fields; leave the
  legacy file intact. An existing new file wins without merging or dual writes.
  Invalid legacy settings must be reported without replacing them with defaults.
- New cache writes use `~/.skm/cache`. Locate legacy registry sources under both
  `~/.cache/skm/registries` (the existing linker root) and
  `dirs::cache_dir()/skm/registries` when distinct. Non-registry caches also have
  consumers of the OS cache root. Startup must not relocate or delete either
  root: their absolute paths may be embedded in existing links. When a canonical
  registry entry is absent, inspect the historical linker root first, then the
  distinct OS cache root, and validate the selected effective origin before
  reading an entry. A conflicting existing entry must be reported, not silently
  bypassed. Explicit refresh or install may populate the new cache and relink
  the selected scope; retain old backing sources for installations that have
  not been reconciled. Test distinct legacy roots using an isolated XDG override
  and the platform's native layout where applicable.
- A check after cache transition must still enforce expected-source validation.
  If a legacy link no longer matches the selected source, report it accurately
  and direct the user to rerun install in that scope. Never report a wrong target
  healthy merely to hide migration differences.
- Old directory-specific global manifests are not auto-discovered or imported
  from the current repository. Document how to review/copy a dedicated old
  global manifest into `~/.skm/skills.yaml` and re-run global installation.
  This intentionally changes existing `--global` scripts; provide explicit
  migration examples and explain the new location.
- Global orphan detection uses the user manifest plus existing development-link
  registrations; it must not treat global skills as orphaned because a different
  project is open. Cache pruning/clearing and reset previews must distinguish
  cache content from authoritative manifests. Do not add legacy-cache deletion
  to startup or routine migration. Keep development-link registration format
  and storage behavior unchanged.
- Downgrading the binary does not restore old command semantics or copy new
  selections back. Retained settings/caches preserve recovery options; document
  explicit export/copy and reinstall steps before using the old CLI. No automatic
  cross-version synchronization or destructive rollback is promised.

## Affected Areas

| Area | Intended responsibility |
| --- | --- |
| `src/config_manager.rs`, `src/config.rs` | User-home paths, bootstrap, base import, empty global manifest, existing schema preservation |
| `src/main.rs`, `src/wizard/`, `src/config_editor.rs` | Scope routing, global init, help/output, distinct base-settings contract |
| `src/installer.rs`, `src/linker.rs`, `src/remover.rs`, `src/version_manager.rs` | Separate manifest/source roots from agent root, global state consistency, expected-source checks |
| `src/registry.rs`, `src/cleaner.rs`, `src/updater.rs`, relevant `src/dev.rs` consumers | Shared-cache path consumers, registry inheritance, safe cleanup and preserved dev registrations |
| Existing unit tests and `tests/` command suites; `Taskfile.yml` if needed | Temporary-home, scope, migration, multi-agent-target, and failure regression coverage; native focused selectors |
| `README.md`, `workspace/docs/installation-scopes.md`, applicable architecture docs | New user layout, workflow and migration guidance; reconcile rather than overwrite local documentation work |
| Spec catalog, release ledger, agent memory | Lifecycle, one planned release, durable approved decisions |

## Acceptance Criteria

1. **AC1 — Silent bootstrap:** A first ordinary invocation in a temporary home
   creates the specified layout, valid base settings, and an empty user manifest
   without initialization output or network work. Repetition and concurrent
   startup preserve existing bytes; unsafe/invalid/unwritable paths fail safely.
2. **AC2 — Scope isolation:** From two distinct working directories, including
   one with a conflicting project manifest, global operations use the same user
   manifest and global registry configuration. Plain commands retain project
   behavior and lockfiles; global commands leave project files byte-identical.
   A same-name registry cache from a different effective URL is rejected before
   skill consumption or writes; legitimate Git URL rewrites still work.
3. **AC3 — Persisted selection:** Global init saves selected agents/skills;
   successful global add/remove and version changes update the user manifest.
   Cancelled, conflicting, or failed operations preserve the previous manifest
   and affected links. Relative global local-skill paths are working-directory
   independent, and unknown metadata survives edits.
4. **AC4 — All selected agents:** A temporary-home fixture covers every supported
   global agent, shared target groups, missing agent directories, invalid IDs,
   no selected targets, dependency closure, and target-name collisions. Install
   creates the expected links once per destination and no unselected targets.
   Repetition is a no-op; injected partial failure rolls back changed links.
5. **AC5 — Global inspection and safety:** Global list/check/version/cleanup
   work outside projects. Check rejects a link to the wrong existing source;
   preflight preserves real target files/directories. Orphan cleanup preserves
   declared global and development skills regardless of the current project.
6. **AC6 — Non-destructive migration:** Legacy settings are imported without
   deletion or loss, new settings win, old backing cache sources remain usable
   across distinct linker/OS cache roots, and canonical-cache refresh/reinstall
   works. Invalid legacy files, conflicting cache origins, mixed old and new
   state, interrupted bootstrap, and rollback limits have test or documented
   demonstration evidence.
7. **AC7 — Preview and communication:** Dry-run and plan JSON leave the complete
   temporary home/project unchanged and do not fetch. JSON remains parseable.
   Help/identity behavior is preserved. Documentation distinguishes global base
   settings from global skills, explains selected-agent installation, and shows
   migration from the former working-directory-based `--global` flow.

## Ordered Delivery Steps

These steps share one release and lifecycle. Complete each prerequisite's
bounded acceptance evidence before beginning its dependent step. AC references
below select only the stated behavior subset; a step does not require behavior
assigned to a later step. Full criterion closure occurs in S5, and isolated
passes do not establish complete feature acceptance.

| Step | Bounded outcome and exclusions | Prerequisites | Acceptance and smallest meaningful checks |
| --- | --- | --- | --- |
| S1 | Establish centralized paths, safe silent bootstrap, non-destructive settings import and origin-validated retained-cache reads. Exclude CLI scope changes and relinking. | Refresh release/remote occupancy; move to development with Memory Impact pending; apply the reserved bump once. | AC1 bootstrap and AC6 import/cache-discovery portions only; config/path/legacy fixtures first, then `task test:cache` and `task test:updater` for changed path consumers. Add a focused Taskfile selector if existing modules cannot isolate the new fixture tests. |
| S2 | Route user-manifest commands and global init through one scope contract; separate manifest-relative sources from home-relative targets. Exclude installation/mutation transaction changes. | S1 paths, cache-origin guards and migration-discovery tests pass. | AC2 path/registry isolation, AC3 init/local-path/metadata, and AC7 preview-routing portions only; path/wizard/config/CLI fixtures first, then `task test:registry-format`, followed by bundle/toolkit consumer modules because manifest/root selection is shared. |
| S3 | Complete the global install transaction and all-selected-agent application. Exclude add/remove/version transaction changes and cleanup ownership. | S2 scope and representation tests pass. | AC4, AC5 install/check safety, AC6 refresh/reinstall, and AC7 install-preview portions; installer/linker failure fixtures first, then global install/check command tests and affected cache, bundle/toolkit consumers. |
| S4 | Make add/remove and version mutations consistent with the selected global manifest, and make maintenance preserve its ownership. Exclude new installation modes and agent targets. | S3 shared installer transaction and global target checks pass. | AC3 mutation/cancellation/rollback, AC5 list/version/cleanup, and AC2 cross-directory mutation portions; remover/version/cleaner fixtures first, then global command integration and affected cache/dev-registration consumers. Add focused Taskfile selectors where needed. |
| S5 | Reconcile user docs, complete acceptance evidence, independent review, final gates and lifecycle delivery. No additional runtime features. | S1–S4 bounded gates pass. | Close AC1–AC7 with candidate-bound evidence; inspect docs/examples, `task workspace:check`, then `task versions:check`; resolve independent review before complete final `task check` and `task test`. Verify actual shared-test and main revisions through native CI. |

### Local peer implementation and review evidence

The following independently reviewed source revisions were integrated after
native peer gates passed. The latest local combined revision is
`ec7f2b87a59af570afbd65f1be6f2ffe1ee254d7`.
These are local peer integrations, not a merge into the configured remote
`development` test target. The WIP records retain the individual review fixes.

| Step | Reviewed source → local integration | Material review fixes |
| --- | --- | --- |
| S1 bootstrap | `57ee1bf` → `b7d0582`; `65ce77a` → `b5440b0`; `b34779c` → `e81eed3` | Deferred bootstrap until settings routing; validated settings writes and reset recovery; guarded retained cache origins, cleanup and literal Git URL rewrites. The registry-cache bootstrap repair `b0f6f43` → `d58ebd7` creates the specified directory after preflight. |
| S2 scope | `80e6e54` → `e1bddf4`; `60712b1` → `9524626` | Guarded unsafe preview ancestors, scope-specific add validation and guidance; resolved relative refresh origins under symlinked home ancestors. |
| S3 install | `22c6d71` → `7b646c7` | Used platform-aware symlink removal and retained file/directory symlink type and target on rollback. |
| S4 maintenance | `5403ad0` → `6e76f98`; `b7c7f0d` → `2ce33b8` | Preserved dependency ownership, refused symlinked cleanup roots, compared native path components and retained global dependency pins during cache pruning. Cleanup and prune now use the selected manifest root consistently through symlinked home ancestors. |
| Reset recovery | `f08853d` → `d61c608` | Prepares safe bootstrap state after confirmation and before reset writes, while preserving declined and preview behavior. |

The integrated peer records identify these source revisions as reviewed before
their respective local integrations. At those integrations the board recorded
approvals by `global-cache-consumers-review`, `global-scope-review`,
`global-scope-refresh-review`, `global-install-review`, and
`global-maintenance-review` for `b34779c`, `80e6e54`, `60712b1`, `22c6d71`,
and `5403ad0` respectively. Earlier integrated records identify `57ee1bf` and
`65ce77a` as reviewed. `global-bootstrap-registry-review` approved exact repair
`b0f6f432bb6b96e090349048fe7a18047cdd04d2` before local integration at
`d58ebd7`. `global-cleaner-root-review` approved `b7c7f0dd771104db07d271d5041c9c787b477365` before integration at `2ce33b8`; `global-reset-bootstrap-review` approved `f08853d52a04b16ef3c7af31b2f2ab88447e9337` before integration at `d61c60809b64cd47da06debc3d4a641f9b8a76a5`. These are historical review events; re-registering the spec clears
previous board approval entries. Slice approvals do not substitute for review
of this S5 documentation or acceptance of the final combined revision.

### Combined acceptance evidence through local revision `ec7f2b8`

The following maps criteria to existing fixtures on the combined source as it
stood before PR #93 merged. It is historical candidate evidence; the
[final acceptance record](#final-acceptance-record-2026-12-27) supersedes it.

| Criterion | Supporting evidence and remaining limit |
| --- | --- |
| AC1 | `src/config_manager.rs` and `tests/global_home.rs` cover valid empty state, byte preservation, concurrent creators, invalid YAML, unsafe types and symlinks. The reviewed repair `b0f6f432bb6b96e090349048fe7a18047cdd04d2`, integrated locally at `d58ebd790520af95dfc246ca8ff5115fe4143076`, creates `.skm/cache/registries` and guards unsafe paths. Independent Linux CLI smoke confirmed the complete silent layout, byte-preserving rerun and partial-state repair, rejection of file, directory-symlink and dangling registry paths before YAML writes, actionable chmod-0500 home failure, 16 concurrent starts, and project/global dry-run and JSON previews with no writes, parseable JSON and zero Git-shim calls. Focused `task test:global-home`, `task test:cache`, and `task test:updater` and native combined `task check` and `task test` passed. Reset recovery fixtures cover fresh and malformed settings, repeat runs, confirmed and declined prompts, unsafe paths, and permission failure before settings/project mutation. Native Windows execution was not part of this evidence. |
| AC2 | `global_manifest_is_shared_across_projects_and_previews_do_not_write`, `global_add_uses_user_registry_override_and_inherited_base_from_either_directory`, and version/inspection fixtures exercise separate projects and effective registries. `cache_transition_retains_legacy_sources_and_rejects_conflicts` and `tests/command_layout.rs` cover origin conflicts and Git rewrites. `cleanup_uses_physical_global_manifest_root_through_symlinked_home_ancestor` covers equivalent logical/physical home spellings and continued rejection of a different origin. |
| AC3 | `src/wizard/prompt.rs::global_prompt_saves_agents_and_cancel_preserves_metadata` covers selected agents and cancellation; global manifest command fixtures cover stable local paths and cross-directory mutation; `global_removal_rolls_back_a_partial_failure` and installer failure fixtures cover rollback. `global_remove_uninstalled_registry_declaration_without_cache`, `global_remove_unlinks_orphan_dependencies_but_retains_shared_ones`, and `global_remove_rejects_manifest_symlink_swap_during_confirmation` cover the reviewed removal repair. |
| AC4 | `global_install_targets_every_selected_agent_and_checks_exact_sources`, `global_install_rejects_bad_targets_and_preflights_all_destinations`, `global_install_applies_registry_dependencies_to_every_selected_target`, and linker target/deduplication tests cover target selection, invalid/no targets and dependencies. Installer collision, stale-plan and injected-failure tests cover preflight and rollback. Native Windows was not executed. |
| AC5 | Global inspection, exact-source check and cross-directory removal/cleanup fixtures in `tests/global_home.rs`, plus cleaner ownership and unsafe-root fixtures, cover declarations, development links, dependency ownership and protected real targets. The symlinked-home cleanup fixture covers orphan and cache-prune previews, dependency pins and conflict rejection. |
| AC6 | Bootstrap import/new-settings/invalid-state fixtures and `cache_transition_retains_legacy_sources_and_rejects_conflicts` cover retained settings and distinct cache roots, conflicting origins, refresh and reinstall. `bootstrap_new_settings_win_over_invalid_legacy` covers existing canonical settings alongside legacy state. An independent reviewer simulated two partial states on runtime source `6e76f98`: one with only custom canonical settings and another with only custom canonical skills plus the cache directory, each with legacy settings. Both regenerated the missing document and preserved existing canonical and legacy bytes. No process was interrupted in that demonstration; the final acceptance record adds an interrupted-process run. Rollback guards fail closed if paths change; no destructive legacy-cache migration is promised. |
| AC7 | `preview_help_identity_and_invalid_arguments_do_not_bootstrap`, global preview snapshots and unsafe ancestor fixtures cover non-writing previews and identity/help behavior; JSON preview coverage is in the command fixtures. `global_add_uses_user_registry_override_and_inherited_base_from_either_directory` checks failure and unchanged state for an `.invalid` registry preview, but does not prove whether transport was attempted. Separately, an independent isolated Git-shim demonstration on runtime source `6e76f98` found that global add/install dry-run and plan JSON against uncached `.invalid` HTTPS failed without invoking Git and left complete home/project snapshots unchanged; these were failed previews, not successful ones. Reset fixtures also verify declined and dry-run operations do not bootstrap or write. README and `workspace/docs/installation-scopes.md` describe separate settings and selected-agent skills, migration, and downgrade/export. |

Final review found that global removal could fail for an uninstalled declaration
with a cold cache or leave orphan dependencies behind. Reviewed source
`33e56f39040e084ad003f8900838f62e8305f1d3` was integrated locally at
`04cd30ea6aa40b3dd8d4a343a44e6e624254e6c3`: it computes closure differences,
preserves shared dependencies, and revalidates manifest paths during staging
and publication. The same repair rechecks project bundle manifest, lock and
link snapshots and target parents after confirmation; the bundle maintenance
interactive regressions cover substitutions and concurrent edits. A later reviewed cold-cache repair, `0bf5c5b137a62f8d244decf0343062ea18547a90` integrated at `ec7f2b8`, allows unrelated declared global links to remain while removing an uninstalled declaration. An unconfigured alias can be removed when its canonical and both legacy cache entries are absent. Conflicting or dangling cache entries and unknown development-owned targets fail closed without writes. The candidate passed `task test:global-home`,
`task test:bundle`, `task check`, `task test` and `task versions:check`; the
local integration ran its native gates. The cold-cache fixtures cover those
ownership and origin cases, including a no-Git preview.

PR #93's hosted Validate run `45865609720` on `c3f090f7345360ed7c2067d6166bbd7cd345347c` passed `task check` but failed all three bundle upgrade cancellation tests during fixture installation: the inherited default SSH registry clone was denied public-key access. The build step was skipped. Reviewed fixture-only source
`06afaf7ea54dedbde4834da7a88ed37303013f44`, integrated locally at `da2f00d`,
sets a local registry and isolates Git subprocess configuration. Its focused
bundle suite and a full test with a fresh home, disabled system Git config and
disabled SSH passed. Native `task check` and `task test` passed on local
integration `ec7f2b8`. Both push CI runs on the merged revision passed after this earlier PR failure.

Whole-spec review exposed two earlier concrete failures. A cleanup regression reproduced
a false different-or-missing-origin error when a home ancestor was symlinked;
`b7c7f0d` reuses the selected manifest root for orphan cleanup and cache-prune
dependency ownership. Its focused cache/global-home suites and aggregate tests
passed. Settings reset could leave required bootstrap state missing; review of
its first fix also found writes after a declined prompt and a permission failure
after settings/project mutation. `f08853d` prepares safe state only after
confirmation and before reset writes. `task test:global-home`, `task check`,
`task test`, and `task versions:check` passed on the repaired candidate, including
an unprivileged mode-0500 fixture. Native peer integration gates passed on the
combined revision `d61c608`. A backup-enabled `clean reset` may still leave a
backup created before a later unsafe-global-state preflight failure; the
`unsafe_reset_with_backup_preserves_settings_and_project` fixture verifies that
settings and project bytes remain unchanged in that case.

Native Windows execution for platform-specific symlink and home behavior has not
been performed; the final acceptance record states this limit. The peer
integration gates exercised the local environment; `development` push CI
subsequently passed at `3a2e359`. Published
bundle release history in a separate default registry is not updated by this
repository; exact bundle pins require publisher-provided history.

## Final acceptance record (2026-12-27)

Reviewed revision: `3a2e359e71e83f342e21cdcded73fecfb22eda5d`, the PR #93 merge
commit. Its tree is identical to PR head `60a113d`. The review was done by an AI
agent working on this closure that did not author the 0.10.0 implementation. It
read the cited tests and source, ran the gates and ran separate CLI smokes.
PR #93 has no GitHub review. The local, untracked
peer board separately holds an `approve` decision for AC-1 to AC-7 at `60a113d`
(reviewer `global-acceptance-review`, reporter `final-pr-evidence-dev`). It covers
this spec: the board's spec path names this file, and its contract revision
`4415baba2c3414c85a392baff7a6267f92fa14228f3b10e2ec353613f3a1b258` is the SHA-256
of this file at `60a113d`. It is corroboration that other clones cannot inspect.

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
| AC1 | `config_manager` unit tests `bootstrap_creates_empty_manifest_and_cache_and_preserves_bytes`, `bootstrap_concurrent_creators_publish_complete_documents`, `bootstrap_rejects_invalid_yaml_and_unexpected_types_without_overwrite` and `bootstrap_rejects_symlink_paths`; `tests/global_home.rs` `simultaneous_startup_preserves_complete_files`, `invalid_and_unsafe_state_fails_before_command`, `bootstrap_repairs_missing_registry_directory_without_replacing_files`, `bootstrap_rejects_unsafe_registry_directory_before_writing_files` and `unwritable_cache_blocks_reset_before_settings_and_project_changes`. Smoke: first start creates the exact layout with no initialization message and no registry clone, a repeat leaves the home unchanged, and a mode-0500 home fails with a permission error on stderr and writes nothing. | met |
| AC2 | `global_manifest_is_shared_across_projects_and_previews_do_not_write`, `global_add_uses_user_registry_override_and_inherited_base_from_either_directory` and `global_versions_and_inspection_use_user_registry_not_project_registry` use conflicting project manifests. `ordinary_install_previews_links_and_lock_then_repeats_without_changes` keeps the project lock unchanged by a global install. `cache_transition_retains_legacy_sources_and_rejects_conflicts` and `cleanup_uses_physical_global_manifest_root_through_symlinked_home_ancestor` reject other origins. `cache_refresh_honors_git_url_rewrites` and the neighboring rewrite and invalid-origin tests in `tests/command_layout.rs` cover rewrites. Smoke: global install and outdated reject a same-alias cache of another origin with manifest and links unchanged; project files stay unchanged through global add, install, use and remove. | met |
| AC3 | `global_prompt_saves_agents_and_cancel_preserves_metadata`; `global_versions_and_inspection_use_user_registry_not_project_registry` (applied `skill use`, metadata kept); `global_removal_rolls_back_a_partial_failure`; `global_remove_and_orphan_cleanup_follow_user_manifest_across_directories`; `global_remove_rejects_manifest_symlink_swap_during_confirmation`. Smoke: add, remove and `skill use` declined at a real terminal prompt, and a `skill use` blocked by a real directory, leave manifest and links unchanged; `--path ./ls` is stored as an absolute path and installs and checks from another directory; an unknown key survives add, use and remove. | met |
| AC4 | `global_install_targets_every_selected_agent_and_checks_exact_sources` installs all 16 supported agents into 15 deduplicated destinations with missing directories and confirms an empty repeat plan. `global_install_rejects_bad_targets_and_preflights_all_destinations` covers no agents, an unknown agent, real files, a symlinked parent and a name collision. `global_install_applies_registry_dependencies_to_every_selected_target` covers closure and `global_install_rolls_back_and_rejects_stale_noop_plans` injected failure. `resolves_every_supported_agent_to_the_documented_paths` and `deduplicates_shared_agent_targets_and_records_claimants` cover target resolution. | met |
| AC5 | The 16-agent test rejects a link to a wrong existing source, and the bad-target test preserves a real file. `global_remove_and_orphan_cleanup_follow_user_manifest_across_directories` keeps declared and development links while another project is open. `global_orphan_cleanup_preserves_configured_skill_links`, `global_orphan_cleanup_removes_unconfigured_cached_skill_links`, `global_cleanup_refuses_symlinked_agent_root_and_preserves_project_links`, `global_cleanup_preview_rejects_unsafe_manifest_without_changes` and `cache_prune_preserves_global_dependency_versions_from_git_cache` cover cleanup. Smoke: list and check run outside any project. | met |
| AC6 | `imports_settings_and_preserves_opaque_fields_after_registry_edits`, `bootstrap_imports_legacy_bytes_and_preserves_unknown_fields`, `bootstrap_new_settings_win_over_invalid_legacy` and `bootstrap_rejects_invalid_yaml_and_unexpected_types_without_overwrite` cover settings. `cache_transition_retains_legacy_sources_and_rejects_conflicts` covers both legacy roots, refresh, stale-link reporting, reinstall and conflicts. Fresh demonstrations: homes holding only new settings or only a new manifest beside legacy settings were completed with existing bytes preserved; 300 startups were sent SIGKILL at random points (179 stopped before publishing a document, 17 between the two documents, 104 after both), every published document was complete, and every rerun succeeded without changing it. Downgrade limits are documented in `workspace/docs/installation-scopes.md`. | met |
| AC7 | `preview_help_identity_and_invalid_arguments_do_not_bootstrap` and the snapshot assertions in the global preview tests. Smoke with a recording Git shim: 11 successful dry-run or JSON previews (global and project install, add, use, upgrade, remove) left home and project unchanged, every JSON plan parsed, and Git ran only `remote`, `remote get-url` and `ls-remote --get-url`; no fetch, clone or pull. `README.md` and `workspace/docs/installation-scopes.md` at this revision separate base settings from global skills, explain selected agents and show the migration. | met |

No runtime defect was found.

Later development is separate evidence. `development` at `bd91194` is 0.11.0 and
differs from `3a2e359` in 33 files under `src/` and `tests/`. The gates run on the
commit that carries this record validate that 0.11.0 tree and these documents;
they are not used as proof for any row above.

Residual limits: The global-home, bundle and command-contract integration suites are
Unix-only (`cfg(unix)`), so those scenarios were not run natively on Windows. Qualification
`46917422101` ran on Windows but covers release self-update. No criterion requires
native Windows execution, so this is a stated limit, not an acceptance gap. A killed
first start can leave an unused `.tmp*` file in `~/.skm` (56 of the 300 runs).

## Validation Gates and Review

Use only Taskfile entrypoints and the repository's
[validation module contracts](../../../validation/README.md). Tests use temporary
homes and projects, local registry fixtures, and serialized environment changes;
never touch the real user installation. New logic requires regression coverage.

During implementation, run changed-component fixtures first, then the direct
and transitive consumer modules identified per step in dependency order.
Deduplicate overlapping selectors; serialize Cargo tasks sharing target storage.
If a needed focused selector is absent, add a minimal Taskfile entrypoint or
document aggregate fallback. Native command integration, migration, concurrency,
and rollback tests are required even when schema parsing passes. The final acceptance record gives the combined-revision evidence and the
remaining platform limit.

Independent exact-candidate review is required for CLI interfaces and filesystem
data integrity. Resolve every finding, freeze source/docs/records, then run full
`task check` and `task test`, including `task versions:check`. Required CI also
runs `task build`. Renew affected review and checks after relevant changes.
Record the actual `development` integration before moving to test and the
verified `main` merge before done; reconcile acceptance, docs, ledger and memory.
Publication remains separately governed by existing release protections.

S5 records and the actual combined candidate require independent review. After review and fixes, run final gates on the frozen candidate and record actual shared-test CI evidence before transitioning state.

## Risks and Constraints

The new global manifest changes a public CLI contract and existing scripts.
Missing agent choices could otherwise produce false-success installations;
wrong scope resolution could overwrite project selections. Cache relocation
could break links in repositories unknown to the current invocation. Concurrent
startup/mutation, unsafe symlinks, and cleanup ownership require explicit failure
tests. Keep these boundaries in the shared path/transaction abstractions rather
than duplicating per-command decisions. No migration may delete data to make
the new layout appear complete.

## Version Impact

| Component | Impact | Release | Rationale |
| --- | --- | --- | --- |
| skm | minor | skm-global-user-installation | Adds a user-owned manifest and changes pre-1.0 global CLI/path contracts; reserve 0.10.0 from released 0.9.1. |

## Release Reservation

Reservation status is `released`, owner `global-user-installation`, timing
`development-start`. The seed already contains the 0.10.0 Cargo source and lockfile.
On 2026-11-26 the shared peer board confirmed baseline 0.9.1 and target 0.10.0;
remote tag lookup found no 0.10.0 tag. Reuse this release without another bump.
The final merge and passing push CI are recorded in Status. Production
0.10.0 was published on 2026-12-15 by run `46916733394`.

## Memory Impact

Status: updated

Rationale: The shipped global-home behavior is recorded in
`workspace/agents/memory/decisions.md` and `workspace/agents/memory/changelog.md`
on 2026-12-27. That entry supersedes the planned, not-implemented status of the
2026-11-06 decision, which is preserved unchanged.
