# Decisions

## 2026-09-30 - Bare invocation shares help update notices

- Type: decision
- Source: user and regression test
- Confidence: high
- Review: none
- Supersedes: none

Content:

Bare `skm` must run the same best-effort startup notice hook as explicit help,
preserving Clap's help output and exit behavior. Incomplete subcommands and
invalid arguments remain outside the help notification path. Existing terminal,
managed-build, and opt-out checks still control whether a notice appears.

## 2026-09-29 - Adopt the Workspace Docs 6.0.0 candidate

- Type: decision
- Source: user
- Confidence: high
- Review: after development integration
- Supersedes: 2026-08-19 - Adopt workspace-docs@5.0.0

Content:

This repository adopts the `workspace-docs@6.0.0` candidate while retaining
the existing Rust CLI layout and task, SDLC, CI, and project-structure guides.
The stable standard aliases remain on released 5.0.0. Concurrent mutating
agents use detached linked worktrees, tracked peer records, and the portable
coordination runtime. Every current spec declares version impact; the shared
SKM candidate is reserved and checked through `workspace/releases.json`.

## 2026-09-26 - Notify the Registry after each production release

- Type: decision
- Source: user
- Confidence: high
- Review: after the first production release that sends it
- Supersedes: none

Content:

Every SKM production release sends a `skm-released` `repository_dispatch` to
`skills-yaml/registry`, whose `Upstream Release` workflow opens a
`docs-review` issue. Development releases do not notify. The job uses the
`workspace-registry-publisher` GitHub App, runs with `continue-on-error`, and
never gates or changes the release.



## 2026-09-28 - Consolidate the SKM command surface

- Type: decision
- Source: user
- Confidence: high
- Review: after development integration
- Supersedes: 2026-09-24 - Use one registry search and add interface for skills and bundles (bundle command alias only)

Content:

Published bundles use `skm add --kind bundle`; the separate `skm bundle`
command is retired. The inert `skm dev mode` command and redundant
`skm init-config` command are retired. Skills-only installation gains a
read-only plan, rollback-protected link application, and a deterministic
project lockfile. `skm skill upgrade --all` updates cached exact pins as one
reviewed change. The configured default registry governs new additions, while
source-less existing pins keep their historical `default` source. Cache refresh
honors project registry overrides. `--registry` is the preferred add spelling;
older `--source` remains accepted.

## 2026-09-26 - Preserve the legacy updater identity handshake

- Type: decision
- Source: user
- Confidence: high
- Review: after cross-platform release qualification
- Supersedes: none

Content:

Older SKM self-updaters may invoke top-level `version` only as an internal
identity probe when `SKM_NO_UPDATE_CHECK=1`. The new binary answers that exact
probe with its embedded identity, including after replacement on Windows.
Ordinary top-level `version` calls and other removed command names remain
unavailable. Release qualification must exercise an old bootstrap updating to
the new candidate.

## 2026-09-26 - Group cache, skill version, and self-update commands

- Type: decision
- Source: user and implementation
- Confidence: high
- Review: after development integration
- Supersedes: 2026-09-26 - Allow breaking command names in CLI reorganization

Content:

SKM groups registry cache operations under `skm cache refresh|status|prune|clear`,
skill version operations under `skm skill versions|use|outdated|upgrade`, and
binary identity and update operations under `skm self version|check|upgrade`.
`skm check` remains the full installation health check. The previous top-level
version and update names, `registry update`, and `clean cache` have no aliases.
Cache refresh fetches remote changes; skill outdated reads cache by default and
refreshes only with `--refresh`.

## 2026-09-26 - Allow breaking command names in CLI reorganization

- Type: decision
- Source: user
- Confidence: high
- Review: when command redesign is specified
- Supersedes: none

Content:

The proposed cache, skill lifecycle, and SKM self-update command reorganization
may replace existing command names without compatibility aliases. The final
command names and behavior remain to be specified before implementation.

## 2026-09-25 - Keep SKM documentation independent of Workspace

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

The README and website present SKM and `skills.yaml` as a general skill
manager for any registry. Workspace toolkit configuration, toolkit `init`
flags, `wk-adopt` adoption, toolkit integrity, and installed Workspace
workflow policy live in `workspace/docs/workspace-toolkit.md`, linked from one
README section. The separation is documentation only; toolkit behavior and
manifest fields are unchanged.


## 2026-09-25 - Confirm planned skill and bundle adds

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

`skm add` shows the planned configuration, resolved skills, and agent link
impact before an interactive confirmation for both individual skills and
published bundles. The default answer is No. `--yes` applies without a prompt;
bundle `--dry-run` and `--json` remain read-only previews. Non-interactive adds
need `--yes`.

## 2026-09-24 - Use one registry search and add interface for skills and bundles

- Type: decision
- Source: user
- Confidence: high
- Review: after development integration
- Supersedes: 2026-09-24 - Install published registry bundles as exact project skills (CLI command shape only)

Content:

SKM should show published manifest bundles and skills together in `skm search`
results and install either through `skm add`. The result kind stays visible;
`--kind skill|bundle` resolves an ID collision. Bundle installation retains the
exact-pin, project-only preview and rollback transaction, while `skm bundle
add` remains a compatibility command.

## 2026-09-24 - Install published registry bundles as exact project skills

- Type: decision
- Source: user
- Confidence: high
- Review: after development integration
- Supersedes: none

Content:

SKM handles Registry metapackage use cases through published schema-2 namespace
manifest bundles. `skm bundle add` expands the selected bundle and exact
same-registry dependencies into explicit project `skills.yaml` pins. The
instructionless dependency package removed from the Registry draft is not a
bundle. Project application previews the complete change and rolls back
configuration and managed links together on failure.

## 2026-06-17 - Adopt workspace-docs@1.0.0

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

skm adopts the workspace documentation standard at `workspace-docs@1.0.0`. Adoption is additive: preserve project-specific guidance and legacy specs, and keep generated agent context inside `AGENT-CONTEXT` markers.

## 2026-06-19 - Standardize Diagnostic Logs to Stderr

- Type: decision
- Source: review
- Confidence: high
- Review: none
- Supersedes: none

Content:

Align skm CLI command outputs with the UI brand and style guide. Diagnostic outputs, installation logs, cache warnings, and interactive confirmations are sent to standard error (stderr). Standard output (stdout) is reserved strictly for successful query outputs meant for piping, such as listing details in `skm list`.

## 2026-06-19 - Implement Skill Removal Feature

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

Implemented `skm remove <SKILL_NAME>` command to safely unlink skill directories from configured agent paths and programmatically update `./skills.yaml` config entries.

## 2026-06-19 - Implement Cleanup and Maintenance Feature

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

Implemented the `skm clean` suite of commands for repository and system maintenance: `skm clean symlinks` for pruning broken/orphaned links, `skm clean cache` for registry pruning (retaining dynamic versions), and `skm clean reset` for fresh states (with home/workspace backups).

## 2026-06-19 - Implement Local Development Mode

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

Implemented local development mode (`skm dev`) commands (`link`, `unlink`, `list`, `show`, `mode`) to enable skill developers to link local workspaces as dev skills and test them on multiple agents without publishing to registries first.

## 2026-06-19 - Implement Skill Version Management

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

Implemented semantic version management (`skm versions`, `skm use`, `skm update-skill`) to allow listing registry skill versions, pinning to a specific version in `skills.yaml`, and upgrading to the latest version dynamically.

## 2026-08-19 - Support Workspace Docs 5 Toolkits

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

SKM 0.2.1 accepts toolkit manifests declaring Workspace Docs 4.x or 5.x
compatibility. The explicit allowlist preserves toolkit 0.1 compatibility while
enabling toolkit 0.2 and the four-stage specification lifecycle.

## 2026-08-19 - Adopt workspace-docs@5.0.0

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: 2026-06-17 - Adopt workspace-docs@1.0.0

Content:

This repository adopts `workspace-docs@5.0.0`. Canonical locations are
`workspace/instructions/`, `workspace/specs/`, `workspace/docs/`,
`workspace/company/`, and `workspace/agents/memory/`. Spec lifecycle is
`backlog -> development -> test -> done`. The configured test target is
`development`; the configured production target is `main`. Generated agent
context is pinned to `workspace-docs@5.0.0`.

## 2026-09-10 - Resolve Exact Registry Skill Dependencies

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

Registry skills may declare exact, same-registry dependencies through the
string-valued Agent Skills metadata keys `skm-version` and
`skm-dependencies`. SKM resolves and validates the complete closure before
writes, rejects cycles and conflicts, and records immutable package versions.
Codex skill projections use the shared `.agents/skills/` discovery path;
managed `.codex/skills/` entries are accepted only for safe migration.

## 2026-09-17 - Keep Search Read-Only

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: 2026-09-15 - Standalone registry search adds unique results (installation behavior only)

Content:

`skm search` is a discovery-only command and must not install or link skills.
It does not expose `--add` or the add-only `--global` option. Search results
direct users to `skm add <skill-name> --source <registry>`, which remains the
command responsible for manifest changes and skill linking.

## 2026-09-19 - Use sequential prompts for init

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: 2026-09-09 - Init edits manifests through a terminal wizard

Content:

`skm init` uses ordinary cooked-terminal, line-by-line prompts instead of a
full-screen TUI. Enter keeps the displayed value, `-` clears an optional value,
and `:q` cancels without writing. Small numbered menus cover agents,
registries, and skills; advanced toolkit/workspace fields are opt-in; and the
complete YAML is shown before save. Existing-file preservation, validation,
atomic replacement, concurrent-edit detection, and non-interactive creation
remain part of the contract.

## 2026-09-22 - Compile and deduplicate agent skill targets in SKM

- Type: decision
- Source: spec
- Confidence: high
- Review: none
- Supersedes: none

Content:

Agent skill-directory paths are compiled into SKM rather than supplied by a
registry. When multiple configured agents claim the same filesystem directory,
SKM resolves, writes, checks, lists, and records that directory once while
retaining every claimant in the lockfile.

## 2026-09-22 - Notify about updates on help requests

- Type: decision
- Source: user
- Confidence: high
- Review: none
- Supersedes: none

Content:

Interactive SKM help requests, including `skm help` and `--help`, should show
the same available-update notice as ordinary commands before Clap prints help.
The notice remains best-effort, terminal-only, and controlled by the existing
startup-check opt-out.

## 2026-09-24 - Delegate Workspace structure management to skills

- Type: decision
- Source: user
- Confidence: high
- Review: after development integration
- Supersedes: none

Content:

SKM removes its dedicated `workspace audit|adopt|upgrade|repair` commands.
Repository assessment, adoption, upgrade, and repair are handled by the
published `workspace/wk-adopt` skill and its exact
`workspace/adopt-workspace-structure` dependency. SKM still installs skills and
toolkits and preserves `workspace:` pins and local source integrity in toolkit
lockfiles. Existing `.skm/workspace-plan.yaml` handoffs are left untouched.
Future registry bundle installation is proposed under generic `skm bundle add`
rather than a Workspace-only command.

## 2026-09-24 - Reserve SKM 0.7.0 For Registry Bundle Installation

- Type: decision
- Source: implementation
- Confidence: high
- Review: after production release
- Supersedes: none

Content:

The `skm bundle add` consumer is the first SKM release that can install
Registry namespace bundles. The existing production 0.6.0 binary lacks that
command, so the bundle-capable candidate uses version 0.7.0 and the generated
Workspace schema-2 manifest requires SKM 0.7.0 or newer. This decision does
not claim a production release.

## 2026-10-05 - Adopt Workspace Docs 7.0.0

- Type: decision
- Source: user and migration spec
- Confidence: high
- Review: after shared-test integration
- Supersedes: 2026-09-29 - Adopt the Workspace Docs 6.0.0 candidate

Content:

The repository pins released `workspace-docs@7.0.0` and both contained standard
aliases select 7.0.0. Retain the Rust CLI layout, manual policy, historical done
specs, and older standard packages. The shared test target is `development`;
v7 done requires verified main merge with reconciled acceptance and records,
while publication remains separate. Blocked specs retain their previous stage,
kind, reason, and resume condition. Governed instruction changes always require
independent exact-candidate review before frozen-candidate full verification.
Use affected Taskfile modules during iteration and no final evidence reuse.
Reuse the already-applied shared SKM 0.9.0 candidate without another bump.
SKM toolkit/bundle runtime support for Workspace Docs 7.x is a separate change.
Explicit older migration specs retain their recorded completion contract.

## 2026-10-05 - Delegate Workspace governance compatibility to skills

- Type: decision
- Source: user and installation-contract spec
- Confidence: high
- Review: after shared-test integration
- Supersedes: the runtime allowlist boundary recorded with Workspace Docs 7.0.0 adoption

Content:

SKM validates toolkit and published bundle installation contracts, while Workspace
skills determine governance compatibility. The legacy
`workspace_docs_compatibility` manifest field is optional ignored YAML metadata;
future major versions do not require changes to SKM. Installation schemas,
minimum SKM versions, adapters, dependencies, provenance, source integrity,
ownership, path safety, and transactional writes remain enforced. Workspace
standard pins remain opaque lockfile identifiers. Reuse the applied shared
0.9.0 candidate without another bump. Local implementation does not prove
shared-test integration, main merge, or publication.

## 2026-10-06 - SKM owns publisher-independent installation formats

- Type: decision
- Source: user and registry-format-ownership spec
- Confidence: high
- Review: after shared-test integration
- Supersedes: 2026-10-05 - Delegate Workspace governance compatibility to skills

Content:

SKM works with registries and owns the skill, manifest, bundle, adapter, and
installation-lock formats. Workspace is an ordinary publisher; runtime rules
must not depend on its namespace, repository, bundle names, governance metadata,
or standard sources. Optional installation metadata is checked uniformly for
all publishers. Unknown root publisher metadata is ignored; existing config and
lock metadata survive without interpretation or source trust. The user explicitly
selected removal of Workspace-only init options and pin/hash handling while
preserving existing YAML data. Generic toolkit/profile installation and actual
package integrity, ownership, path, dependency, and transaction checks remain.
Repository development governance is separate. Reuse the applied shared 0.9.0
candidate; local completion does not prove integration or publication.

## 2026-10-06 - Require actual legacy bootstrap qualification

- Type: decision
- Source: user and release review
- Confidence: high
- Review: after production qualification
- Supersedes: none

Content:

Before publishing the command-reorganized SKM 0.9.0 release, qualify both the consecutive recent development pair and an immutable older development binary using version/update on Linux, macOS Intel/ARM, and Windows. A recent self-command binary cannot count as legacy evidence. Preserve all current-pair, exact-revision, artifact integrity, and protected-production gates. Use the normal configured-reviewer approval path under the user's explicit production-release instruction without altering protections.

## 2026-10-06 - Adopt Workspace toolkit 0.7.2 validation ordering

- Type: decision
- Source: user and workspace-toolkit-0-7-2 spec
- Confidence: high
- Review: after shared-test integration
- Supersedes: none

Content:

Workspace toolkit 0.7.2 supplies ordered validation guidance while Workspace
Docs remains 7.0.0. Repository-owned adoption/coordination instructions and
SDLC/module guidance now map changed behavior to direct/transitive consumers,
run changed-component checks before consumer checks in dependency order,
block dependent stages on failure, and treat missing coverage as a gap.
Deduplicate overlaps, group cycles, assess old/new rename/deletion relationships,
and justify safe fallback for unknown impact. Preserve full final Taskfile
checks after independent review and native protections. SKM runtime format
ownership, Rust layout, historical standard packages, and personal staging
are unchanged; this local follow-up does not prove integration or publication.

## 2026-10-06 - Keep governance pins outside SKM installation manifests

- Type: decision
- Source: user and decouple-workspace-pin spec
- Confidence: high
- Review: after main promotion
- Supersedes: requiring the Workspace Docs project pin in skills.yaml

Content:

Workspace governance is declared by the generated AGENTS context and the
contained standard aliases under workspace/instructions/standards/workspace-docs.
The repository structure gate validates those declarations without requiring
Workspace metadata in the SKM installation manifest. Remove the obsolete root
workspace/trusted_sources blocks from this project's committed example and
local staged/working configuration; preserve all other installation selections.
Generic repository privacy checks remain enforced. SKM retains optional generic
toolkit/bundle/profile formats and preserves arbitrary publisher metadata at
runtime without interpreting it. No new governance configuration format or
SKM runtime version bump is required.

## 2026-11-06 - Plan a user-owned global skill manifest

- Type: decision
- Source: user and specification
- Confidence: high
- Review: before implementation
- Supersedes: none

Content:

The user requests silent startup creation of `~/.skm`, with shared cache and a
global `skills.yaml` recording user-selected skills and agents. The user explicitly
confirmed that plain `skm install` remains project-local and `skm install --global`
uses the user manifest and installs for all its selected agents. The backlog
specification `workspace/specs/development/configuration/global-user-installation.md`
defines the proposed scope, base-settings separation, migration safeguards and
acceptance gates. This is planned behavior, not an implemented or released feature.
The separate existing base settings and legacy cache must be considered before
changing paths; do not infer global skill ownership from the current project.

## 2026-11-10 - Registry bundles as first-class skills.yaml entries

- Type: decision
- Source: user
- Confidence: high
- Review: pending development integration
- Supersedes: none

Content:

Registry-published bundles are declared as `kind: bundle` entries in the
`skills.yaml` `skills` list and are never unpacked into individual member pins
in the manifest. Resolution of bundle members (plus transitive same-registry
dependencies) happens at install/check time via `linker::resolve_entries`. The
lockfile (`skills.lock.yaml`) records both the bundle entry and its resolved
members, making membership drift and version drift detectable by `skm check`.
`skm add --kind bundle` writes the single bundle entry; re-adding is idempotent.
Backward compatible: entries without `kind` are treated as `skill`.

## 2026-11-26 - Publish exact bundle release history

- Type: decision
- Source: user and specification
- Confidence: high
- Review: after development integration
- Supersedes: none

Content:

Schema-2 registry bundles may publish exact numeric release history using
`bundle_versions`; the current bundle and package fields remain the latest
projection for older readers. Bundle aliases select the greatest release, while
exact pins remain stable until explicitly changed. The skills lock records the
selected release as well as its members; legacy bundles retain alias behavior.

## 2026-12-27 - CLI registry options and install previews

- Type: decision
- Source: spec
- Confidence: high
- Review: none
- Supersedes: none

Content:

Use `-r, --registry` in help and search suggestions. Preserve `--source`
for add and dev link, plus `-s` for dev link. Install previews with either
`--json` or `--dry-run` remain read-only even with `--yes`, including toolkits.

## 2026-12-27 - Ship the user-owned global skill home

- Type: decision
- Source: spec and review
- Confidence: high
- Review: none
- Supersedes: planned, not-implemented status of "2026-11-06 - Plan a user-owned global skill manifest"

Content:

SKM 0.10.0 ships `~/.skm` with separate `config.yaml` base settings, `skills.yaml`
global skill selection, and a shared `cache/`. Commands stay project-scoped by
default. `--global` reads only the user manifest from any directory and installs
to every agent selected there. Global skills have no lockfile; since 0.11.0 the
global `skills.lock.yaml` records plugin state only. Published bundles remain
project-only. Startup imports legacy settings without deleting them. Legacy cache
roots are kept and used only when their origin matches the configured registry.

## 2026-12-27 - Bundles use the ordinary skills-list path

- Type: decision
- Source: spec and review
- Confidence: high
- Review: none
- Supersedes: none

Content:

SKM 0.10.0 removed the separate bundle transaction in `src/bundle.rs`. `skm add`
writes only a manifest entry for a skill or bundle and does not change links or
the lockfile. `skm install` is the transaction that links everything, so scripts
must run it after `add`. Remove, clean, outdated and upgrade resolve bundle
entries and keep links that another entry still owns. This builds on the
2026-11-10 bundle entry and 2026-11-26 release history decisions.
