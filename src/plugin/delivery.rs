use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::config::{supports_plugins, SkillSpec};
use crate::linker::{self, ResolvedEntry};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Providers = BTreeMap<PluginTarget, BTreeSet<String>>;
type ManagedLinks = BTreeMap<PathBuf, PathBuf>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PluginTarget {
    pub(crate) plugin: String,
    pub(crate) agent: String,
}

#[derive(Debug)]
pub(crate) struct LinkClaim {
    pub(crate) path: PathBuf,
    pub(crate) skill: SkillSpec,
    pub(crate) agents: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct DeliveryGroup {
    pub(crate) targets: BTreeSet<PluginTarget>,
    pub(crate) suppress: Vec<LinkClaim>,
    pub(crate) restore: Vec<LinkClaim>,
}

#[derive(Default)]
struct Destination<'a> {
    claim: Option<LinkClaim>,
    requested: BTreeMap<&'a str, &'a PluginTarget>,
    previous: BTreeSet<&'a PluginTarget>,
}

enum LinkAction {
    Suppress(LinkClaim),
    Restore(LinkClaim),
}

/// Plan from verified release contents and previously verified native delivery.
/// Suppression is conditional on native verification of the entire group and
/// revalidation of the managed links before mutation.
pub(crate) fn plan_delivery(
    entries: &[ResolvedEntry],
    agents: &[String],
    project: &Path,
    global: bool,
    requested: &Providers,
    previous: &Providers,
    managed: &ManagedLinks,
) -> Result<Vec<DeliveryGroup>> {
    let skills = linker::linkable_entries(entries);
    linker::validate_unique_skill_targets(&skills)?;
    let plugin_targets: BTreeSet<_> = requested.keys().chain(previous.keys()).collect();
    let all_agents: BTreeSet<_> = agents
        .iter()
        .chain(plugin_targets.iter().map(|target| &target.agent))
        .cloned()
        .collect();
    let directories = linker::resolve_agent_skill_targets(
        &all_agents.into_iter().collect::<Vec<_>>(),
        project,
        global,
    )?;
    let root = if global {
        dirs::home_dir().ok_or("Could not determine home directory")?
    } else {
        project.to_path_buf()
    };
    let physical_root = root.canonicalize()?;

    let mut destinations = BTreeMap::<PathBuf, Destination>::new();
    let mut agent_dirs = BTreeMap::<&str, Vec<&Path>>::new();
    for directory in &directories {
        for agent in &directory.agents {
            agent_dirs.entry(agent).or_default().push(&directory.path);
        }
        let claimants: Vec<_> = directory
            .agents
            .iter()
            .filter(|agent| agents.contains(agent))
            .cloned()
            .collect();
        if claimants.is_empty() {
            continue;
        }
        for skill in &skills {
            let path = physical_destination(&root, &physical_root, &directory.path, &skill.name)?;
            // The final component is the validated canonical skill ID, so the
            // absolute destination alone identifies a claim.
            let claim = destinations
                .entry(path.clone())
                .or_default()
                .claim
                .get_or_insert_with(|| LinkClaim {
                    path,
                    skill: skill.clone(),
                    agents: Vec::new(),
                });
            claim.agents.extend(claimants.iter().cloned());
            claim.agents.sort_unstable();
            claim.agents.dedup();
        }
    }

    let mut agent_providers = BTreeMap::new();
    for (providers, is_requested) in [(requested, true), (previous, false)] {
        for (target, skill_ids) in providers {
            let agent = target.agent.as_str();
            if !supports_plugins(agent) {
                return Err(format!("Agent '{agent}' does not support plugin delivery").into());
            }
            for id in skill_ids {
                linker::valid_id(id)?;
                if is_requested {
                    if let Some(other) = agent_providers.insert((agent, id), &target.plugin) {
                        return Err(format!(
                            "Conflicting plugin providers for skill '{id}': '{other}' and '{}' both provide it for agent '{agent}'",
                            target.plugin
                        ).into());
                    }
                }
                for directory in &agent_dirs[agent] {
                    let path = physical_destination(&root, &physical_root, directory, id)?;
                    let destination = destinations.entry(path.clone()).or_default();
                    if is_requested {
                        if let Some(other) = destination.requested.values().next() {
                            if other.plugin != target.plugin {
                                return Err(format!(
                                    "Conflicting plugin providers for skill '{id}' at {}: '{}' for '{}' and '{}' for '{agent}'",
                                    path.display(), other.plugin, other.agent, target.plugin
                                ).into());
                            }
                        }
                        destination.requested.insert(agent, target);
                    } else {
                        destination.previous.insert(target);
                    }
                }
            }
        }
    }

    let mut edges = BTreeMap::new();
    let mut actions = BTreeMap::new();
    for (path, destination) in destinations {
        let Destination {
            claim,
            requested,
            previous,
        } = destination;
        let action = if requested.is_empty() && previous.is_empty() {
            None
        } else if let Some(claim) = claim {
            if requested.is_empty() {
                let present = validate_destination(&path, &root, &physical_root, managed)?;
                (!present).then_some(LinkAction::Restore(claim))
            } else {
                let link_agents: Vec<_> = claim
                    .agents
                    .iter()
                    .filter(|agent| !requested.contains_key(agent.as_str()))
                    .map(String::as_str)
                    .collect();
                if !link_agents.is_empty() {
                    let plugin_agents: Vec<_> = requested.keys().copied().collect();
                    return Err(format!(
                        "Conflicting delivery at {}. Plugin delivery required by {}. Link delivery required by {}.",
                        path.display(),
                        plugin_agents.join(", "),
                        link_agents.join(", ")
                    ).into());
                }
                validate_destination(&path, &root, &physical_root, managed)?;
                Some(LinkAction::Suppress(claim))
            }
        } else {
            if !requested.is_empty() {
                validate_destination(&path, &root, &physical_root, managed)?;
            }
            None
        };
        if let Some(action) = action {
            actions.insert(path.clone(), action);
        }
        let neighbors: BTreeSet<_> = previous
            .into_iter()
            .chain(requested.into_values())
            .collect();
        if !neighbors.is_empty() {
            edges.insert(path, neighbors);
        }
    }
    Ok(connected_groups(plugin_targets, &edges, actions))
}

fn physical_destination(
    root: &Path,
    physical_root: &Path,
    directory: &Path,
    skill: &str,
) -> Result<PathBuf> {
    let path = linker::get_skill_target_path(directory, skill)?;
    crate::installer::validate_parent(root, &path)?;
    Ok(physical_root.join(path.strip_prefix(root)?))
}

fn validate_destination(
    path: &Path,
    root: &Path,
    physical_root: &Path,
    managed: &ManagedLinks,
) -> Result<bool> {
    let scoped_path = root.join(path.strip_prefix(physical_root)?);
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_symlink() {
        if let Some(source) = managed.get(path).or_else(|| managed.get(&scoped_path)) {
            if linker::symlink_points_to(path, source)? {
                return Ok(true);
            }
        }
    }
    Err(format!("Unmanaged skill destination: {}", path.display()).into())
}

fn connected_groups<'a>(
    targets: BTreeSet<&'a PluginTarget>,
    edges: &BTreeMap<PathBuf, BTreeSet<&'a PluginTarget>>,
    mut actions: BTreeMap<PathBuf, LinkAction>,
) -> Vec<DeliveryGroup> {
    let mut by_target = BTreeMap::<&PluginTarget, Vec<&Path>>::new();
    for (path, neighbors) in edges {
        for target in neighbors {
            by_target.entry(target).or_default().push(path);
        }
    }
    let (mut visited_targets, mut visited_paths) = (BTreeSet::new(), BTreeSet::new());
    let mut groups = Vec::new();
    for target in targets {
        if !visited_targets.insert(target) {
            continue;
        }
        let mut group = DeliveryGroup::default();
        let mut queue = VecDeque::from([target]);
        while let Some(target) = queue.pop_front() {
            group.targets.insert(target.clone());
            for &path in by_target.get(target).into_iter().flatten() {
                if !visited_paths.insert(path) {
                    continue;
                }
                for &neighbor in &edges[path] {
                    if visited_targets.insert(neighbor) {
                        queue.push_back(neighbor);
                    }
                }
                match actions.remove(path) {
                    Some(LinkAction::Suppress(claim)) => group.suppress.push(claim),
                    Some(LinkAction::Restore(claim)) => group.restore.push(claim),
                    None => {}
                }
            }
        }
        groups.push(group);
    }
    groups
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const TOOLKIT: &str = "workspace/toolkit";
    const SHARED: &str = ".agents/skills/fix-bug";
    const CLAUDE: &str = ".claude/skills/fix-bug";

    struct Fixture {
        _root: tempfile::TempDir,
        project: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let project = root.path().canonicalize().unwrap().join("project");
            fs::create_dir(&project).unwrap();
            fs::write(
                project.join("skills.yaml"),
                "name: fixture\nregistries: {fixture: ./registry}\n",
            )
            .unwrap();
            Self {
                _root: root,
                project,
            }
        }

        fn entries(&self, skills: &[SkillSpec]) -> Vec<ResolvedEntry> {
            let registry = self.project.join("registry");
            linker::resolve_entries_with(skills, &self.project, |skill, project| {
                if skill.path.is_some() {
                    linker::resolve_skill_source_dir(skill, project)
                } else {
                    linker::resolve_registry_skill_source_dir(skill, &registry)
                }
            })
            .unwrap()
        }

        fn local_skill(&self) -> SkillSpec {
            let path = self.project.join("local");
            fs::create_dir(&path).unwrap();
            fs::write(
                path.join("SKILL.md"),
                "---\nname: fix-bug\n---\n# Fix bug\n",
            )
            .unwrap();
            SkillSpec {
                name: "workspace/fix-bug".into(),
                path: Some("local".into()),
                source: None,
                version: None,
                kind: None,
            }
        }

        fn registry_skill(&self, id: &str, metadata: &str) -> SkillSpec {
            let path = self
                .project
                .join(format!("registry/skills/workspace/{id}/v1.0.0"));
            fs::create_dir_all(&path).unwrap();
            fs::write(
                path.join("SKILL.md"),
                format!("---\nname: {id}\nmetadata:\n  skm-version: '1.0.0'\n{metadata}---\n"),
            )
            .unwrap();
            SkillSpec {
                name: format!("workspace/{id}"),
                version: Some("1.0.0".into()),
                source: Some("fixture".into()),
                path: None,
                kind: None,
            }
        }

        fn bundle(&self) -> (SkillSpec, SkillSpec) {
            let direct = self.registry_skill("fix-bug", "");
            self.registry_skill("review-changes", "");
            fs::write(
                self.project.join("registry/skills/workspace/manifest.yaml"),
                "schema_version: 2\nnamespace: workspace\npackages:\n  fix-bug: 1.0.0\n  review-changes: 1.0.0\nbundles:\n  starter:\n    packages: [fix-bug, review-changes]\n",
            )
            .unwrap();
            let bundle = SkillSpec {
                name: "workspace/starter".into(),
                version: Some("latest".into()),
                kind: Some("bundle".into()),
                ..direct.clone()
            };
            (bundle, direct)
        }

        fn plan(
            &self,
            entries: &[ResolvedEntry],
            agents: &[&str],
            requested: &Providers,
            previous: &Providers,
            managed: &ManagedLinks,
        ) -> Result<Vec<DeliveryGroup>> {
            let agents: Vec<_> = agents.iter().map(|agent| (*agent).to_owned()).collect();
            plan_delivery(
                entries,
                &agents,
                &self.project,
                false,
                requested,
                previous,
                managed,
            )
        }
    }

    fn provider(plugin: &str, agent: &str, ids: &[&str]) -> (PluginTarget, BTreeSet<String>) {
        let target = PluginTarget {
            plugin: plugin.into(),
            agent: agent.into(),
        };
        (target, ids.iter().map(|id| (*id).to_owned()).collect())
    }

    fn toolkit(agent: &str) -> Providers {
        BTreeMap::from([provider(TOOLKIT, agent, &["fix-bug"])])
    }

    fn link(source: &Path, path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(source, path).unwrap();
    }

    #[test]
    #[serial_test::serial]
    fn global_codex_goose_reject_mixed_delivery() {
        struct HomeGuard(Option<std::ffi::OsString>);
        impl Drop for HomeGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(value) => std::env::set_var("HOME", value),
                    None => std::env::remove_var("HOME"),
                }
            }
        }

        let fixture = Fixture::new();
        let entries = fixture.entries(&[fixture.local_skill()]);
        let home = fixture.project.with_file_name("home");
        let path = home.join(SHARED);
        let source = fixture.project.join("local");
        link(&source, &path);
        let _guard = HomeGuard(std::env::var_os("HOME"));
        std::env::set_var("HOME", &home);

        let error = plan_delivery(
            &entries,
            &["codex".into(), "goose".into()],
            &fixture.project,
            true,
            &toolkit("codex"),
            &Providers::new(),
            &ManagedLinks::from([(path.clone(), source.clone())]),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("Plugin delivery required by codex"),
            "{error}"
        );
        assert!(error.contains("Link delivery required by goose"), "{error}");
        assert!(error.contains(path.to_str().unwrap()), "{error}");
        assert_eq!(fs::read_link(path).unwrap(), source);
    }

    #[test]
    fn shared_unanimous_delivery_suppresses_once() {
        let fixture = Fixture::new();
        let entries = fixture.entries(&[fixture.local_skill()]);
        let path = fixture.project.join(SHARED);
        let source = fixture.project.join("local");
        link(&source, &path);
        let alias = fixture.project.with_file_name("alias");
        symlink(&fixture.project, &alias).unwrap();
        let requested = BTreeMap::from([
            provider(TOOLKIT, "codex", &["fix-bug"]),
            provider(TOOLKIT, "antigravity", &["fix-bug"]),
        ]);
        let groups = plan_delivery(
            &entries,
            &["codex".into(), "antigravity".into()],
            &alias,
            false,
            &requested,
            &Providers::new(),
            &ManagedLinks::from([(alias.join(SHARED), source.clone())]),
        )
        .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].targets, requested.into_keys().collect());
        let [claim] = groups[0].suppress.as_slice() else {
            panic!("expected one suppression")
        };
        assert_eq!(claim.path, path);
        assert_eq!(claim.skill.name, "workspace/fix-bug");
        assert_eq!(claim.agents, ["antigravity", "codex"]);
        assert_eq!(fs::read_link(path).unwrap(), source);
    }

    #[test]
    fn unrelated_link_only_skill_does_not_block_plugin_delivery() {
        let fixture = Fixture::new();
        let entries = fixture.entries(&[fixture.local_skill(), fixture.registry_skill("lint", "")]);
        let path = fixture.project.join(".agents/skills/lint");
        let stale_source = fixture.project.join("removed-lint");
        link(&stale_source, &path);

        let groups = fixture
            .plan(
                &entries,
                &["codex"],
                &toolkit("codex"),
                &Providers::new(),
                &ManagedLinks::new(),
            )
            .unwrap();
        assert_eq!(groups.len(), 1);
        let [claim] = groups[0].suppress.as_slice() else {
            panic!("expected one suppression")
        };
        assert_eq!(claim.path, fixture.project.join(SHARED));
        assert!(groups[0].restore.is_empty());
        assert_eq!(fs::read_link(path).unwrap(), stale_source);
    }

    #[test]
    fn dependency_is_a_link_claimant() {
        let fixture = Fixture::new();
        let direct = fixture.registry_skill(
            "review-changes",
            "  skm-dependencies: 'workspace/fix-bug@1.0.0'\n",
        );
        fixture.registry_skill("fix-bug", "");
        let groups = fixture
            .plan(
                &fixture.entries(&[direct]),
                &["codex"],
                &toolkit("codex"),
                &Providers::new(),
                &ManagedLinks::new(),
            )
            .unwrap();
        let [claim] = groups[0].suppress.as_slice() else {
            panic!("expected one suppression")
        };
        assert_eq!(claim.path, fixture.project.join(SHARED));
        assert_eq!(claim.skill.name, "workspace/fix-bug");
        assert_eq!(claim.skill.version.as_deref(), Some("1.0.0"));
    }

    #[test]
    fn bundle_members_are_link_claimants() {
        let fixture = Fixture::new();
        let (bundle, _) = fixture.bundle();
        let groups = fixture
            .plan(
                &fixture.entries(&[bundle]),
                &["codex"],
                &toolkit("codex"),
                &Providers::new(),
                &ManagedLinks::new(),
            )
            .unwrap();
        let [claim] = groups[0].suppress.as_slice() else {
            panic!("expected one suppression")
        };
        assert_eq!(claim.path, fixture.project.join(SHARED));
        assert_eq!(claim.skill.name, "workspace/fix-bug");
    }

    #[test]
    fn duplicate_members_produce_one_claim() {
        let fixture = Fixture::new();
        let (bundle, direct) = fixture.bundle();
        let groups = fixture
            .plan(
                &fixture.entries(&[bundle, direct]),
                &["codex"],
                &toolkit("codex"),
                &Providers::new(),
                &ManagedLinks::new(),
            )
            .unwrap();
        assert_eq!(groups[0].suppress.len(), 1);
        assert_eq!(groups[0].suppress[0].agents, ["codex"]);
    }

    #[test]
    fn overlapping_providers_same_agent_fail() {
        let fixture = Fixture::new();
        let requested = BTreeMap::from([
            provider(TOOLKIT, "codex", &["fix-bug"]),
            provider("other/toolkit", "codex", &["fix-bug"]),
        ]);
        let error = fixture
            .plan(
                &[],
                &[],
                &requested,
                &Providers::new(),
                &ManagedLinks::new(),
            )
            .unwrap_err()
            .to_string();
        for expected in [
            "Conflicting plugin providers",
            "codex",
            "fix-bug",
            TOOLKIT,
            "other/toolkit",
        ] {
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn overlapping_providers_shared_path_fail() {
        let fixture = Fixture::new();
        let requested = BTreeMap::from([
            provider(TOOLKIT, "codex", &["fix-bug"]),
            provider("other/toolkit", "antigravity", &["fix-bug"]),
        ]);
        let error = fixture
            .plan(
                &[],
                &[],
                &requested,
                &Providers::new(),
                &ManagedLinks::new(),
            )
            .unwrap_err()
            .to_string();
        let path = fixture.project.join(SHARED);
        for expected in [
            path.to_str().unwrap(),
            "codex",
            "antigravity",
            TOOLKIT,
            "other/toolkit",
        ] {
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn unmanaged_destinations_are_preserved() {
        for kind in [
            "file",
            "directory",
            "unowned link",
            "wrong target",
            "dangling link",
        ] {
            let fixture = Fixture::new();
            let entries = fixture.entries(&[fixture.local_skill()]);
            let path = fixture.project.join(SHARED);
            let source = fixture.project.join("local");
            let mut managed = ManagedLinks::new();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            match kind {
                "file" => fs::write(&path, "keep file").unwrap(),
                "directory" => {
                    fs::create_dir(&path).unwrap();
                    fs::write(path.join("sentinel"), "keep directory").unwrap();
                }
                "unowned link" => symlink(&source, &path).unwrap(),
                "wrong target" => {
                    symlink(&fixture.project, &path).unwrap();
                    managed.insert(path.clone(), source.clone());
                }
                "dangling link" => {
                    let missing = fixture.project.join("missing");
                    symlink(&missing, &path).unwrap();
                    managed.insert(path.clone(), missing);
                }
                _ => unreachable!(),
            }
            let error = fixture
                .plan(
                    &entries,
                    &["codex"],
                    &toolkit("codex"),
                    &Providers::new(),
                    &managed,
                )
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("Unmanaged skill destination"),
                "{kind}: {error}"
            );
            assert!(error.contains(path.to_str().unwrap()), "{error}");
            match kind {
                "file" => assert_eq!(fs::read_to_string(path).unwrap(), "keep file"),
                "directory" => assert_eq!(
                    fs::read_to_string(path.join("sentinel")).unwrap(),
                    "keep directory"
                ),
                "unowned link" => assert_eq!(fs::read_link(path).unwrap(), source),
                "wrong target" => assert_eq!(fs::read_link(path).unwrap(), fixture.project),
                "dangling link" => assert_eq!(
                    fs::read_link(path).unwrap(),
                    fixture.project.join("missing")
                ),
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn independent_destinations_form_separate_groups() {
        let fixture = Fixture::new();
        let entries = fixture.entries(&[fixture.local_skill()]);
        let requested = BTreeMap::from([
            provider(TOOLKIT, "claude", &["fix-bug"]),
            provider(TOOLKIT, "codex", &["fix-bug"]),
        ]);
        let groups = fixture
            .plan(
                &entries,
                &["claude", "codex"],
                &requested,
                &Providers::new(),
                &ManagedLinks::new(),
            )
            .unwrap();
        assert_eq!(groups.len(), 2);
        for (group, (agent, path)) in groups.iter().zip([("claude", CLAUDE), ("codex", SHARED)]) {
            assert_eq!(group.targets, toolkit(agent).into_keys().collect());
            let [claim] = group.suppress.as_slice() else {
                panic!("expected one suppression")
            };
            assert_eq!(claim.path, fixture.project.join(path));
        }
    }

    #[test]
    fn connected_destinations_form_one_group() {
        let fixture = Fixture::new();
        let entries = fixture.entries(&[fixture.local_skill()]);
        let requested = BTreeMap::from([
            provider(TOOLKIT, "codex", &["fix-bug"]),
            provider(TOOLKIT, "antigravity", &["fix-bug", "review-changes"]),
        ]);
        let previous = BTreeMap::from([provider("other/retired", "codex", &["review-changes"])]);
        let groups = fixture
            .plan(
                &entries,
                &["antigravity"],
                &requested,
                &previous,
                &ManagedLinks::new(),
            )
            .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0].targets,
            requested.into_keys().chain(previous.into_keys()).collect()
        );
        let [claim] = groups[0].suppress.as_slice() else {
            panic!("expected one suppression")
        };
        assert_eq!(claim.path, fixture.project.join(SHARED));
        assert!(groups[0].restore.is_empty());
    }

    #[test]
    fn removed_plugin_restores_required_links() {
        let fixture = Fixture::new();
        let entries = fixture.entries(&[fixture.local_skill()]);
        let path = fixture.project.join(SHARED);
        let source = fixture.project.join("local");
        let previous = toolkit("antigravity");
        let groups = fixture
            .plan(
                &entries,
                &["codex"],
                &Providers::new(),
                &previous,
                &ManagedLinks::new(),
            )
            .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].targets, previous.clone().into_keys().collect());
        assert!(groups[0].suppress.is_empty());
        let [claim] = groups[0].restore.as_slice() else {
            panic!("expected one restoration")
        };
        assert_eq!(claim.path, path);
        assert_eq!(claim.skill.path.as_deref(), Some("local"));
        assert_eq!(claim.agents, ["codex"]);
        assert_eq!(
            fs::symlink_metadata(&path).unwrap_err().kind(),
            ErrorKind::NotFound
        );

        link(&source, &path);
        let groups = fixture
            .plan(
                &entries,
                &["codex"],
                &Providers::new(),
                &previous,
                &ManagedLinks::from([(path.clone(), source.clone())]),
            )
            .unwrap();
        assert!(groups[0].restore.is_empty());
        assert_eq!(fs::read_link(path).unwrap(), source);
    }

    #[test]
    fn removed_plugin_does_not_restore_unused_skill() {
        let fixture = Fixture::new();
        let groups = fixture
            .plan(
                &[],
                &["codex"],
                &Providers::new(),
                &toolkit("codex"),
                &ManagedLinks::new(),
            )
            .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].targets, toolkit("codex").into_keys().collect());
        assert!(groups[0].restore.is_empty());
        assert!(groups[0].suppress.is_empty());
        assert_eq!(
            fs::symlink_metadata(fixture.project.join(SHARED))
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound
        );
    }

    #[test]
    fn failed_preflight_preserves_all_links() {
        let fixture = Fixture::new();
        let entries = fixture.entries(&[fixture.local_skill()]);
        let source = fixture.project.join("local");
        let managed = ManagedLinks::from([
            (fixture.project.join(SHARED), source.clone()),
            (fixture.project.join(CLAUDE), source.clone()),
        ]);
        for path in managed.keys() {
            link(&source, path);
        }
        let sentinel = fixture.project.join(".cursor/skills/fix-bug");
        fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
        fs::write(&sentinel, "keep me").unwrap();
        let requested = BTreeMap::from([
            provider(TOOLKIT, "claude", &["fix-bug"]),
            provider(TOOLKIT, "codex", &["fix-bug"]),
            provider(TOOLKIT, "cursor", &["fix-bug"]),
        ]);
        let error = fixture
            .plan(
                &entries,
                &["claude", "codex"],
                &requested,
                &Providers::new(),
                &managed,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains(sentinel.to_str().unwrap()), "{error}");
        let unsafe_parent = fixture.project.join(".github/skills");
        link(&fixture.project.join(".cursor/skills"), &unsafe_parent);
        let error = fixture
            .plan(
                &entries,
                &["claude", "codex"],
                &toolkit("copilot"),
                &Providers::new(),
                &managed,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("Unsafe skill target parent"), "{error}");
        assert!(error.contains(unsafe_parent.to_str().unwrap()), "{error}");

        let error = fixture
            .plan(
                &entries,
                &["goose"],
                &toolkit("codex"),
                &Providers::new(),
                &managed,
            )
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Plugin delivery required by codex"),
            "{error}"
        );
        assert!(error.contains("Link delivery required by goose"), "{error}");
        for path in managed.keys() {
            assert_eq!(fs::read_link(path).unwrap(), source);
        }
        assert_eq!(fs::read_to_string(sentinel).unwrap(), "keep me");
    }
}
