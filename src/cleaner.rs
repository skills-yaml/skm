use crate::config::SkillsConfig;
use crate::config_manager::{get_base_config_path, get_cache_dir, BaseConfig};
use crate::dev::DevConfig;
use crate::linker;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Symlink status
#[derive(Debug, Clone, PartialEq)]
pub enum SymlinkStatus {
    Valid,
    Broken,
    Orphaned,
}

/// Symlink information
#[derive(Debug, Clone)]
pub struct SymlinkInfo {
    pub path: PathBuf,
    pub target: PathBuf,
    pub agent: String,
    pub skill_name: String,
    pub status: SymlinkStatus,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum ResetItemKind {
    BaseSettings,
    Config,
    Cache,
    Symlink,
}

#[derive(Debug, Clone)]
struct ResetItem {
    name: String,
    path: PathBuf,
    kind: ResetItemKind,
}

fn protected_plugin_paths(
    root: &Path,
    global: bool,
    lock: Option<&[u8]>,
) -> Result<BTreeSet<PathBuf>, Box<dyn std::error::Error>> {
    let mut protected = BTreeMap::<PathBuf, BTreeSet<String>>::new();
    for record in crate::installer::recorded_plugins(lock)? {
        for (agent, state) in record.agents {
            let Some(verified) = &state.verified else {
                continue;
            };
            for path in
                crate::plugin::skill_paths(root, global, &agent, &verified.release.provided_skills)?
            {
                protected.entry(path).or_default().insert(agent.clone());
            }
        }
    }
    for (path, agents) in &protected {
        match fs::symlink_metadata(path) {
            Ok(_) => eprintln!(
                "[WARN] Unmanaged plugin collision at '{}' for agents [{}]. Preserved.",
                path.display(),
                agents.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(protected.into_keys().collect())
}

/// Clean up broken and orphaned symlinks
pub fn clean_symlinks(
    global: bool,
    broken: bool,
    orphaned: bool,
    all: bool,
    dry_run: bool,
    yes: bool,
    verbose: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let current_dir = std::env::current_dir()?;

    // Determine what to clean
    let clean_broken = broken || all;
    let clean_orphaned = orphaned || all;

    if !clean_broken && !clean_orphaned {
        return Err("Must specify at least one of --broken, --orphaned, or --all".into());
    }

    let scope = crate::ManifestScope::select(global, &current_dir)?;
    let previous_lock = crate::installer::preflight_lock(&scope.root, None)?;
    let project_config = match fs::symlink_metadata(&scope.path) {
        Ok(_) => Some(crate::load_config(&scope.path)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if clean_orphaned && project_config.is_none() {
        return Err(
            "Cannot identify orphaned links without skills.yaml in the selected scope".into(),
        );
    }

    let known_skills = if clean_orphaned {
        collect_known_skill_names(project_config.as_ref(), &scope.root, global)?
    } else {
        HashSet::new()
    };

    // Find all symlinks
    let agents = if global {
        linker::SUPPORTED_AGENTS
            .iter()
            .map(|s| s.to_string())
            .collect()
    } else {
        project_config
            .as_ref()
            .map(|config| config.agents.clone())
            .unwrap_or_default()
    };

    let scope_root = if global {
        dirs::home_dir().ok_or("Cannot resolve home")?
    } else {
        current_dir.clone()
    };
    let target_groups = linker::resolve_agent_skill_targets(&agents, &current_dir, global)?;
    // Validate every root before walking any of them, including symlinked ancestors.
    for target_group in &target_groups {
        validate_cleanup_root(&scope_root, &target_group.path)?;
    }
    let protected = protected_plugin_paths(&scope.root, global, previous_lock.as_deref())?;
    let mut symlinks_to_clean: Vec<SymlinkInfo> = Vec::new();

    for target_group in target_groups {
        validate_cleanup_root(&scope_root, &target_group.path)?;
        let base_dir = target_group.path;
        let agent = target_group.agents.join(", ");

        if !base_dir.exists() {
            if verbose {
                eprintln!("Agent directory does not exist: {}", base_dir.display());
            }
            continue;
        }

        // Recursively find all symlinks in this agent directory using walkdir
        for entry in walkdir::WalkDir::new(&base_dir)
            .min_depth(1)
            .follow_root_links(false)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| !protected.contains(entry.path()))
            .filter_map(|e| e.ok())
        {
            let path = entry.path();
            if path.is_symlink() {
                let target = match fs::read_link(path) {
                    Ok(t) => t,
                    Err(_) => continue,
                };

                let rel_path = match path.strip_prefix(&base_dir) {
                    Ok(p) => p,
                    Err(_) => continue,
                };
                let skill_name = rel_path.to_string_lossy().to_string();

                let target_abs = if target.is_absolute() {
                    target.clone()
                } else {
                    path.parent().unwrap_or(Path::new(".")).join(&target)
                };
                let is_broken = !target_abs.exists();

                let status = if is_broken {
                    SymlinkStatus::Broken
                } else if clean_orphaned && !known_skills.contains(rel_path) {
                    SymlinkStatus::Orphaned
                } else {
                    SymlinkStatus::Valid
                };

                if (clean_broken && status == SymlinkStatus::Broken)
                    || (clean_orphaned && status == SymlinkStatus::Orphaned)
                {
                    symlinks_to_clean.push(SymlinkInfo {
                        path: path.to_path_buf(),
                        target,
                        agent: agent.clone(),
                        skill_name,
                        status,
                    });
                }
            }
        }
    }

    if symlinks_to_clean.is_empty() {
        eprintln!("No symlinks to clean");
        return Ok(());
    }

    if dry_run {
        println!("Would clean {} symlinks:", symlinks_to_clean.len());
        for info in &symlinks_to_clean {
            let status = match info.status {
                SymlinkStatus::Broken => "broken",
                SymlinkStatus::Orphaned => "orphaned",
                _ => "unknown",
            };
            println!(
                "  [{}] {} -> {} (agent: {}, skill: {})",
                status,
                info.path.display(),
                info.target.display(),
                info.agent,
                info.skill_name
            );
        }
        return Ok(());
    }

    // Confirm with user
    if !yes {
        eprintln!("Found {} symlinks to clean:", symlinks_to_clean.len());
        for info in &symlinks_to_clean {
            let status = match info.status {
                SymlinkStatus::Broken => "broken",
                SymlinkStatus::Orphaned => "orphaned",
                _ => "unknown",
            };
            eprintln!(
                "  [{}] {} -> {}",
                status,
                info.path.display(),
                info.target.display()
            );
        }
        eprint!("\nClean these symlinks? [y/N] ");
        std::io::stderr().flush()?;

        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;

        if !matches!(input.trim().to_lowercase().as_str(), "y" | "yes") {
            eprintln!("Cleanup cancelled.");
            return Ok(());
        }
    }

    if crate::installer::preflight_lock(&scope.root, None)? != previous_lock {
        return Err("skills.lock.yaml changed during cleanup; retry".into());
    }
    // Refuse changed parents or links before removing any candidate, and recheck
    // each parent immediately before its mutation.
    for info in &symlinks_to_clean {
        crate::installer::validate_parent(&scope_root, &info.path)?;
        if fs::read_link(&info.path)? != info.target {
            return Err(format!("Link changed during cleanup: {}", info.path.display()).into());
        }
    }
    let mut cleaned = 0;
    for info in &symlinks_to_clean {
        if verbose {
            eprintln!("Removing: {}", info.path.display());
        }
        crate::installer::validate_parent(&scope_root, &info.path)?;
        if fs::read_link(&info.path)? != info.target {
            return Err(format!("Link changed during cleanup: {}", info.path.display()).into());
        }
        crate::installer::remove_symlink(&info.path)?;
        cleaned += 1;
    }

    eprintln!("Cleaned {} symlinks", cleaned);

    Ok(())
}

fn validate_cleanup_root(
    scope_root: &Path,
    target_root: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::installer::validate_parent(scope_root, &target_root.join(".skm-safety-check"))
}

fn collect_known_skill_names(
    project_config: Option<&SkillsConfig>,
    project_root: &Path,
    global: bool,
) -> Result<HashSet<PathBuf>, Box<dyn std::error::Error>> {
    let mut known = collect_declared_skill_names_with(
        project_config,
        project_root,
        global,
        linker::resolve_skill_dependency_closure,
    )?;
    let dev_config = DevConfig::load(global)?;
    insert_dev_skill_names(&mut known, dev_config.skills.into_keys())?;
    Ok(known)
}

fn collect_declared_skill_names_with<F>(
    config: Option<&SkillsConfig>,
    root: &Path,
    global: bool,
    resolve: F,
) -> Result<HashSet<PathBuf>, Box<dyn std::error::Error>>
where
    F: Fn(
        &[crate::config::SkillSpec],
        &Path,
    ) -> Result<Vec<crate::config::SkillSpec>, Box<dyn std::error::Error>>,
{
    let mut known = HashSet::new();
    if let Some(config) = config {
        let skills = if global || config.skills.iter().any(|skill| skill.is_bundle()) {
            resolve(&config.skills, root)?
        } else {
            config.skills.clone()
        };
        let mut names: Vec<String> = skills.into_iter().map(|skill| skill.name).collect();
        if config.skills.iter().any(|skill| skill.is_bundle()) {
            names.extend(installed_bundle_member_names(config, root)?);
        }
        for name in names {
            // Preserve legacy nested links as well as discoverable direct-child links.
            let path = linker::validated_skill_path(&name)?;
            if let Some(leaf) = path.file_name() {
                known.insert(PathBuf::from(leaf));
            }
            known.insert(path);
        }
    }
    Ok(known)
}

fn insert_dev_skill_names(
    known: &mut HashSet<PathBuf>,
    names: impl IntoIterator<Item = String>,
) -> Result<(), Box<dyn std::error::Error>> {
    for name in names {
        known.insert(linker::validated_skill_path(&name)?);
    }
    Ok(())
}

#[derive(Deserialize)]
struct CleanupLock {
    #[serde(default)]
    bundles: Vec<CleanupBundle>,
}

#[derive(Deserialize)]
struct CleanupBundle {
    name: String,
    source: String,
    members: Vec<CleanupMember>,
}

#[derive(Deserialize)]
struct CleanupMember {
    name: String,
}

fn installed_bundle_member_names(
    config: &SkillsConfig,
    project_root: &Path,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let path = project_root.join(crate::installer::LOCKFILE_NAME);
    let Some(bytes) = crate::installer::read_regular_optional(&path)? else {
        return Ok(Vec::new());
    };
    let lock: CleanupLock = serde_yaml::from_value(crate::installer::parse_lock(
        &bytes,
        crate::installer::LegacyLockKind::Skills,
    )?)?;
    let mut names = Vec::new();
    for bundle in lock.bundles {
        if config.skills.iter().any(|skill| {
            skill.is_bundle()
                && skill.name == bundle.name
                && skill.source.as_deref() == Some(bundle.source.as_str())
        }) {
            for member in bundle.members {
                linker::validate_skill_name(&member.name)?;
                names.push(member.name);
            }
        }
    }
    Ok(names)
}

/// Clean up registry cache
#[allow(clippy::too_many_arguments)]
pub fn clean_cache(
    all: bool,
    old_versions: bool,
    keep: usize,
    dry_run: bool,
    yes: bool,
    stats: bool,
    verbose: bool,
    registry: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    if stats {
        return show_cache_stats(registry);
    }

    let base_config = BaseConfig::load()?;

    let registries_to_clean: Vec<String> = if all {
        base_config.registries.keys().cloned().collect()
    } else if let Some(ref name) = registry {
        if !base_config.registries.contains_key(name) {
            return Err(format!("Registry '{}' not found", name).into());
        }
        vec![name.clone()]
    } else {
        return Err("Must specify a registry or use --all".into());
    };

    if old_versions {
        return clean_old_versions(&registries_to_clean, keep, dry_run, yes, verbose);
    }

    // Full cache cleanup
    let mut total_size = 0;
    let mut total_removed = 0;
    let mut paths_to_remove = Vec::new();

    for reg_name in &registries_to_clean {
        // Explicit clearing removes only this canonical entry. It does not
        // trust its contents or touch retained legacy sources, so it can also
        // recover a conflicting origin.
        let cache_path = linker::canonical_registry_path(reg_name)
            .ok_or_else(|| format!("Invalid registry name: {reg_name}"))?;
        let home = dirs::home_dir().ok_or("Could not determine user home directory")?;
        for parent in [
            home.join(".skm"),
            home.join(".skm/cache"),
            home.join(".skm/cache/registries"),
        ] {
            match fs::symlink_metadata(&parent) {
                Ok(metadata) if metadata.file_type().is_dir() => (),
                Ok(_) => {
                    return Err(
                        format!("Expected a real cache directory: {}", parent.display()).into(),
                    )
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => return Err(error.into()),
            }
        }
        let exists = match fs::symlink_metadata(&cache_path) {
            Ok(metadata) if metadata.file_type().is_dir() || metadata.file_type().is_symlink() => {
                true
            }
            Ok(_) => {
                return Err(format!(
                    "Expected a cache directory or symlink: {}",
                    cache_path.display()
                )
                .into())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        if !exists {
            if verbose {
                eprintln!(
                    "Cache for '{}' does not exist: {}",
                    reg_name,
                    cache_path.display()
                );
            }
            continue;
        }

        // Calculate size
        let size = if fs::symlink_metadata(&cache_path)?.file_type().is_symlink() {
            0
        } else {
            calculate_directory_size(&cache_path)?
        };
        total_size += size;
        paths_to_remove.push((reg_name.clone(), cache_path, size));
    }

    if paths_to_remove.is_empty() {
        eprintln!("No registry caches to clean");
        return Ok(());
    }

    if dry_run {
        println!("Would clean the following registry caches:");
        for (reg_name, cache_path, size) in &paths_to_remove {
            println!(
                "  - {} ({}): {} ({} MB)",
                reg_name,
                cache_path.display(),
                format_size(*size),
                format_size_mb(*size)
            );
        }
        println!(
            "\nWould clean {} registry caches ({} bytes total)",
            paths_to_remove.len(),
            total_size
        );
        return Ok(());
    }

    // Confirm with user
    if !yes {
        eprintln!("Found {} registry caches to clean:", paths_to_remove.len());
        for (reg_name, cache_path, size) in &paths_to_remove {
            eprintln!(
                "  - {}: {} ({} MB)",
                reg_name,
                cache_path.display(),
                format_size_mb(*size)
            );
        }
        eprint!("\nClean these caches? [y/N] ");
        std::io::stderr().flush()?;

        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;

        if !matches!(input.trim().to_lowercase().as_str(), "y" | "yes") {
            eprintln!("Cleanup cancelled.");
            return Ok(());
        }
    }

    for (reg_name, cache_path, _) in &paths_to_remove {
        if verbose {
            eprintln!(
                "Removing cache for '{}': {}",
                reg_name,
                cache_path.display()
            );
        }
        if fs::symlink_metadata(cache_path)?.file_type().is_symlink() {
            fs::remove_file(cache_path)?;
        } else {
            fs::remove_dir_all(cache_path)?;
        }
        total_removed += 1;
    }

    eprintln!(
        "Cleaned {} registry caches ({} freed)",
        total_removed,
        format_size(total_size)
    );

    Ok(())
}

/// Clean old skill versions
pub fn clean_old_versions(
    registries: &[String],
    keep: usize,
    dry_run: bool,
    yes: bool,
    verbose: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let current_dir = std::env::current_dir()?;
    let project_config_path = current_dir.join("skills.yaml");
    let project_config = if project_config_path.exists() {
        Some(SkillsConfig::load_from_file(&project_config_path)?)
    } else {
        None
    };
    let global_scope = crate::ManifestScope::select(true, &current_dir)?;
    let global_config = match fs::symlink_metadata(&global_scope.path) {
        Ok(_) => Some(crate::load_config(&global_scope.path)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    // Global installs have no lockfile, so resolve their complete ownership
    // against the user manifest and its own effective registry URLs. A missing
    // or conflicting source makes pruning unsafe and must fail before writes.
    let global_config = if let Some(mut global) = global_config {
        let dependencies =
            linker::resolve_skill_dependency_closure(&global.skills, &global_scope.root)?;
        global.skills.extend(dependencies);
        Some(global)
    } else {
        None
    };
    let mut protected_config = project_config.or_else(|| global_config.clone());
    if let (Some(protected), Some(global)) = (&mut protected_config, global_config) {
        protected.skills.extend(global.skills);
    }
    let mut total_freed = 0;
    let mut versions_removed = 0;
    let versions_to_remove =
        find_old_version_candidates(registries, keep, protected_config.as_ref(), verbose)?;
    let candidate_bytes = versions_to_remove.iter().map(|(_, size)| size).sum::<u64>();

    if versions_to_remove.is_empty() {
        eprintln!("No old versions to remove");
        return Ok(());
    }

    if dry_run {
        println!("Would remove the following old versions:");
        for (version_path, size) in &versions_to_remove {
            println!("  - {} ({} bytes)", version_path.display(), size);
        }
        println!(
            "\nWould remove {} old versions ({} bytes total)",
            versions_to_remove.len(),
            candidate_bytes
        );
        return Ok(());
    }

    // Confirm with user
    if !yes {
        eprintln!("Found {} old versions to remove:", versions_to_remove.len());
        for (version_path, size) in &versions_to_remove {
            eprintln!("  - {} ({} bytes)", version_path.display(), size);
        }
        eprint!("\nClean these old versions? [y/N] ");
        std::io::stderr().flush()?;

        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;

        if !matches!(input.trim().to_lowercase().as_str(), "y" | "yes") {
            eprintln!("Cleanup cancelled.");
            return Ok(());
        }
    }

    for (version_path, size) in &versions_to_remove {
        if verbose {
            eprintln!("Removing old version: {}", version_path.display());
        }
        fs::remove_dir_all(version_path)?;
        total_freed += size;
        versions_removed += 1;
    }

    eprintln!(
        "Removed {} old versions ({} freed)",
        versions_removed,
        format_size(total_freed)
    );

    Ok(())
}

fn find_old_version_candidates(
    registries: &[String],
    keep: usize,
    project_config: Option<&SkillsConfig>,
    verbose: bool,
) -> Result<Vec<(PathBuf, u64)>, Box<dyn std::error::Error>> {
    let mut versions_to_remove = Vec::new();

    for reg_name in registries {
        let root = std::env::current_dir()?;
        // Cleanup owns only canonical cache entries, while validation also
        // protects retained legacy sources from being consumed implicitly.
        linker::effective_registry_path(reg_name, &root)?;
        let cache_path = linker::canonical_registry_path(reg_name)
            .ok_or_else(|| format!("Invalid registry name: {reg_name}"))?;

        if !cache_path.exists() {
            if verbose {
                eprintln!("Cache for '{}' does not exist", reg_name);
            }
            continue;
        }

        // A canonical local-directory cache may be a symlink into a user's
        // registry. Never prune versions from that external backing source.
        if fs::symlink_metadata(&cache_path)?.file_type().is_symlink() {
            continue;
        }
        let skills_dir = cache_path.join("skills");
        if !skills_dir.exists() {
            continue;
        }

        // Find all version directories by finding SKILL.md files
        let mut skill_to_versions: std::collections::HashMap<PathBuf, Vec<PathBuf>> =
            std::collections::HashMap::new();

        for entry in walkdir::WalkDir::new(&skills_dir)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == "SKILL.md") {
                if let Some(version_dir) = path.parent() {
                    let version_name = version_dir
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    // Skip 'latest' and 'default' from cleanup candidates
                    if version_name == "latest" || version_name == "default" {
                        continue;
                    }
                    if let Some(skill_dir) = version_dir.parent() {
                        skill_to_versions
                            .entry(skill_dir.to_path_buf())
                            .or_default()
                            .push(version_dir.to_path_buf());
                    }
                }
            }
        }

        for (skill_dir, mut versions) in skill_to_versions {
            if versions.len() > keep {
                let protected =
                    protected_skill_versions(reg_name, &skills_dir, &skill_dir, project_config);
                // Sort by modification time (oldest first)
                versions.sort_by(|a, b| {
                    let a_time = a
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or_else(|_| SystemTime::now());
                    let b_time = b
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or_else(|_| SystemTime::now());
                    a_time.cmp(&b_time)
                });

                let remove_count = versions.len() - keep;
                for version_path in versions
                    .iter()
                    .filter(|path| !protected.contains(&canonical_or_original(path)))
                    .take(remove_count)
                {
                    let size = calculate_directory_size(version_path)?;
                    versions_to_remove.push((version_path.clone(), size));
                }
            }
        }
    }

    Ok(versions_to_remove)
}

fn protected_skill_versions(
    registry: &str,
    skills_root: &Path,
    skill_dir: &Path,
    project_config: Option<&SkillsConfig>,
) -> HashSet<PathBuf> {
    let mut protected = HashSet::new();

    for alias in ["latest", "default"] {
        let alias_path = skill_dir.join(alias);
        if alias_path.is_symlink() {
            if let Ok(target) = fs::canonicalize(&alias_path) {
                protected.insert(target);
            }
        }
    }

    let Ok(skill_name) = skill_dir.strip_prefix(skills_root) else {
        return protected;
    };
    if let Some(config) = project_config {
        for skill in &config.skills {
            if skill.path.is_some()
                || !linker::validated_skill_path(&skill.name).is_ok_and(|name| name == skill_name)
                || skill.source.as_deref().unwrap_or("default") != registry
            {
                continue;
            }
            let version = skill.version.as_deref().unwrap_or("latest");
            if matches!(version, "latest" | "default") {
                continue;
            }
            let version = if version.starts_with('v') {
                version.to_string()
            } else {
                format!("v{version}")
            };
            protected.insert(canonical_or_original(&skill_dir.join(version)));
        }
    }

    protected
}

fn canonical_or_original(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Reset SKM to clean state
#[allow(clippy::too_many_arguments)]
pub fn reset(
    config: bool,
    cache: bool,
    symlinks: bool,
    all: bool,
    backup: bool,
    backup_dir: Option<String>,
    dry_run: bool,
    yes: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let current_dir = std::env::current_dir()?;

    // Determine what to reset
    let reset_config = config || all;
    let reset_cache = cache || all;
    let reset_symlinks = symlinks || all;

    if !reset_config && !reset_cache && !reset_symlinks {
        return Err("Must specify at least one of --config, --cache, --symlinks, or --all".into());
    }

    let project_lock = if reset_config || reset_symlinks {
        Some(crate::installer::preflight_lock(&current_dir, None)?)
    } else {
        None
    };
    let global_lock = if reset_symlinks {
        let scope = crate::ManifestScope::select(true, &current_dir)?;
        let previous = crate::installer::preflight_lock(&scope.root, None)?;
        Some((scope.root, previous))
    } else {
        None
    };

    // Determine backup directory
    let backup_dir = if backup {
        let dir = match backup_dir {
            Some(path_str) => PathBuf::from(path_str),
            None => dirs::home_dir()
                .map(|d| d.join(".skm-backups"))
                .unwrap_or_else(|| PathBuf::from(".skm-backups")),
        };
        Some(dir)
    } else {
        None
    };

    // Collect items to reset
    let mut items = Vec::new();

    if reset_config {
        if let Some(path) = get_base_config_path() {
            items.push(ResetItem {
                name: "Global base settings (global skills manifest is retained)".to_string(),
                path,
                kind: ResetItemKind::BaseSettings,
            });
        }

        let project_config = current_dir.join("skills.yaml");
        if project_config.exists() {
            items.push(ResetItem {
                name: "Project configuration".to_string(),
                path: project_config,
                kind: ResetItemKind::Config,
            });
        }
    }

    if reset_cache {
        if let Some(cache_dir) = get_cache_dir() {
            if cache_dir.exists() {
                items.push(ResetItem {
                    name: "Shared cache (authoritative manifests are retained)".to_string(),
                    path: cache_dir,
                    kind: ResetItemKind::Cache,
                });
            }
        }
    }

    if reset_symlinks {
        let protected_global = protected_plugin_paths(
            &current_dir,
            true,
            global_lock.as_ref().and_then(|(_, bytes)| bytes.as_deref()),
        )?;
        let protected_project = protected_plugin_paths(
            &current_dir,
            false,
            project_lock.as_ref().and_then(|bytes| bytes.as_deref()),
        )?;
        let agents = linker::SUPPORTED_AGENTS
            .iter()
            .map(|agent| (*agent).to_string())
            .collect::<Vec<_>>();
        for target in linker::resolve_agent_skill_targets(&agents, &current_dir, true)? {
            collect_reset_symlinks(
                &dirs::home_dir().ok_or("Cannot resolve home")?,
                &target.path,
                &format!("Global {}", target.agents.join(", ")),
                &protected_global,
                &mut items,
            )?;
        }
        for target in linker::resolve_agent_skill_targets(&agents, &current_dir, false)? {
            collect_reset_symlinks(
                &current_dir,
                &target.path,
                &format!("Project {}", target.agents.join(", ")),
                &protected_project,
                &mut items,
            )?;
        }
    }

    if items.is_empty() {
        eprintln!("No items to reset");
        return Ok(());
    }

    if dry_run {
        println!("Would reset the following items:");
        for item in &items {
            println!("  - {}: {}", item.name, item.path.display());
        }
        if let Some(ref dir) = backup_dir {
            println!("\nBackups would be created in: {}", dir.display());
        }
        return Ok(());
    }

    // Confirm with user
    if !yes {
        eprintln!("About to reset the following items:");
        for item in &items {
            eprintln!("  - {}: {}", item.name, item.path.display());
        }
        if let Some(ref dir) = backup_dir {
            eprintln!("\nBackups will be created in: {}", dir.display());
        }
        eprint!("\nReset these items? [y/N] ");
        std::io::stderr().flush()?;

        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;

        if !matches!(input.trim().to_lowercase().as_str(), "y" | "yes") {
            eprintln!("Reset cancelled.");
            return Ok(());
        }
    }

    if let Some(previous) = project_lock {
        if crate::installer::preflight_lock(&current_dir, None)? != previous {
            return Err("Project skills.lock.yaml changed during reset; retry".into());
        }
    }
    if let Some((root, previous)) = global_lock {
        if crate::installer::preflight_lock(&root, None)? != previous {
            return Err("Global skills.lock.yaml changed during reset; retry".into());
        }
    }
    // Check the global destination before creating backup directories or modifying files.
    if reset_config {
        crate::config_manager::check_base_settings_target(false)?;
    }
    if let Some(ref dir) = backup_dir {
        fs::create_dir_all(dir)?;
    }

    // Perform reset with optional backup
    let mut reset_count = 0;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (index, item) in items.iter().enumerate() {
        if let Some(backup_dir) = backup_dir.as_ref().filter(|_| item.path.exists()) {
            let backup_path = backup_dir.join(format!(
                "{timestamp}_{index:03}_{}.backup",
                sanitize_backup_name(&item.name)
            ));

            backup_reset_item(item, &backup_path)?;
            eprintln!("Backed up {} to {}", item.name, backup_path.display());
        }

        match item.kind {
            ResetItemKind::BaseSettings => crate::config_manager::write_base_settings(
                &serde_yaml::to_value(BaseConfig::new())?,
            )?,
            ResetItemKind::Symlink => crate::installer::remove_symlink(&item.path)?,
            ResetItemKind::Config | ResetItemKind::Cache if item.path.is_dir() => {
                fs::remove_dir_all(&item.path)?
            }
            ResetItemKind::Config | ResetItemKind::Cache => fs::remove_file(&item.path)?,
        }
        eprintln!("Reset: {}", item.name);
        reset_count += 1;
    }

    eprintln!("\nReset {} items", reset_count);

    if reset_config {
        eprintln!("\nTo reinitialize, run:");
        eprintln!("  skm setup");
    }

    Ok(())
}

fn collect_reset_symlinks(
    scope_root: &Path,
    root: &Path,
    label: &str,
    protected: &BTreeSet<PathBuf>,
    items: &mut Vec<ResetItem>,
) -> Result<(), Box<dyn std::error::Error>> {
    if !root.exists() && !root.is_symlink() {
        return Ok(());
    }

    if validate_cleanup_root(scope_root, root).is_err() {
        return Ok(());
    }
    for entry in walkdir::WalkDir::new(root)
        .min_depth(1)
        .follow_root_links(false)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| !protected.contains(entry.path()))
    {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.file_type().is_symlink() {
            let relative = entry.path().strip_prefix(root).unwrap_or(entry.path());
            items.push(ResetItem {
                name: format!("{label} symlink {}", relative.display()),
                path: entry.path().to_path_buf(),
                kind: ResetItemKind::Symlink,
            });
        }
    }

    Ok(())
}

fn sanitize_backup_name(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '-'
            }
        })
        .collect()
}

fn backup_reset_item(
    item: &ResetItem,
    backup_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    if item.kind == ResetItemKind::Symlink {
        let target = fs::read_link(&item.path)?;
        let target = if target.is_absolute() {
            target
        } else {
            item.path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(target)
        };
        linker::symlink_dir(&target, backup_path)?;
    } else if item.path.is_dir() {
        copy_dir_all(&item.path, backup_path)?;
    } else {
        fs::copy(&item.path, backup_path)?;
    }

    Ok(())
}

/// Show cache statistics
pub fn show_cache_stats(registry: Option<String>) -> Result<(), Box<dyn std::error::Error>> {
    let base_config = BaseConfig::load()?;

    let registries: Vec<String> = if let Some(ref name) = registry {
        if !base_config.registries.contains_key(name) {
            return Err(format!("Registry '{}' not found", name).into());
        }
        vec![name.clone()]
    } else {
        base_config.registries.keys().cloned().collect()
    };

    let mut total_size = 0;
    let mut total_skills = 0;
    let mut total_versions = 0;

    println!("Cache Statistics:");
    println!("{}", "=".repeat(50));

    for reg_name in &registries {
        let root = std::env::current_dir()?;
        // Report the same validated entry that registry consumers use.
        let cache_path = linker::effective_registry_path(reg_name, &root)?;

        let (size, skill_count, version_count) = if cache_path.exists() {
            let size = calculate_directory_size(&cache_path)?;
            let skills_dir = cache_path.join("skills");

            let mut skill_dirs = std::collections::HashSet::new();
            let mut version_dirs = std::collections::HashSet::new();

            if skills_dir.exists() {
                for entry in walkdir::WalkDir::new(&skills_dir)
                    .into_iter()
                    .filter_map(|e| e.ok())
                {
                    let path = entry.path();
                    if path.file_name().is_some_and(|name| name == "SKILL.md") {
                        if let Some(version_dir) = path.parent() {
                            version_dirs.insert(version_dir.to_path_buf());
                            if let Some(skill_dir) = version_dir.parent() {
                                skill_dirs.insert(skill_dir.to_path_buf());
                            }
                        }
                    }
                }
            }

            (size, skill_dirs.len(), version_dirs.len())
        } else {
            (0, 0, 0)
        };

        total_size += size;
        total_skills += skill_count;
        total_versions += version_count;

        println!("\nRegistry: {}", reg_name);
        println!("  Path: {}", cache_path.display());
        println!(
            "  Size: {} ({} MB)",
            format_size(size),
            format_size_mb(size)
        );
        println!(
            "  Cached: {}",
            if cache_path.exists() { "Yes" } else { "No" }
        );
        if cache_path.exists() {
            println!("  Skills: {}", skill_count);
            println!("  Versions: {}", version_count);
        }
    }

    println!("\n{}", "-".repeat(50));
    println!(
        "Total: {} registries, {} MB, {} skills, {} versions",
        registries.len(),
        format_size_mb(total_size),
        total_skills,
        total_versions
    );

    Ok(())
}

// Helper functions

/// Calculate total size of a directory
fn calculate_directory_size(path: &Path) -> Result<u64, Box<dyn std::error::Error>> {
    let mut size = 0;

    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let metadata = entry.metadata()?;

        if metadata.is_dir() {
            size += calculate_directory_size(&entry.path())?;
        } else {
            size += metadata.len();
        }
    }

    Ok(size)
}

/// Format size in human-readable format
fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} bytes", bytes)
    }
}

/// Format size in MB
fn format_size_mb(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    format!("{:.2}", bytes as f64 / MB as f64)
}

/// Copy a directory recursively
fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if !src.exists() {
        return Ok(());
    }

    if src.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let src_path = entry.path();
            let dst_path = dst.join(entry.file_name());
            copy_dir_all(&src_path, &dst_path)?;
        }
    } else {
        fs::copy(src, dst)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct CurrentDirGuard {
        original: PathBuf,
    }

    impl CurrentDirGuard {
        fn new(new_dir: &Path) -> Self {
            let original = std::env::current_dir().unwrap();
            std::env::set_current_dir(new_dir).unwrap();
            Self { original }
        }
    }

    impl Drop for CurrentDirGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.original);
        }
    }

    struct EnvVarGuard {
        key: String,
        original: Option<String>,
    }

    impl EnvVarGuard {
        fn new(key: &str, new_value: &str) -> Self {
            let original = std::env::var(key).ok();
            std::env::set_var(key, new_value);
            Self {
                key: key.to_string(),
                original,
            }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            if let Some(ref val) = self.original {
                std::env::set_var(&self.key, val);
            } else {
                std::env::remove_var(&self.key);
            }
        }
    }

    fn temp_project() -> std::path::PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "skm-test-cleaner-{}-{}",
            std::process::id(),
            unique
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    #[serial]
    fn test_clean_symlinks() {
        let temp = temp_project();
        let _guard = CurrentDirGuard::new(&temp);
        let home_temp = temp.join("mock_home");
        fs::create_dir_all(&home_temp).unwrap();
        let _home_guard = EnvVarGuard::new("HOME", home_temp.to_str().unwrap());

        // Create skills.yaml in project dir
        let config = SkillsConfig {
            name: "test-project".to_string(),
            version: Some("0.1.0".to_string()),
            agents: vec!["claude".to_string()],
            skills: vec![crate::config::SkillSpec {
                name: "software-development/spec".to_string(),
                version: Some("latest".to_string()),
                source: None,
                path: None,
                kind: None,
            }],
            registries: None,
            toolkit: None,
            bundles: Vec::new(),
            profiles: Vec::new(),
            plugins: Vec::new(),
            metadata: Default::default(),
        };
        config.save_to_file(temp.join("skills.yaml")).unwrap();

        // Create simulated agent skill directories
        let agent_dir = temp
            .join(".claude")
            .join("skills")
            .join("software-development");
        fs::create_dir_all(&agent_dir).unwrap();

        // 1. Create a valid symlink target (simulated skill source dir)
        let skill_src = temp
            .join("src_skills")
            .join("software-development")
            .join("spec");
        fs::create_dir_all(&skill_src).unwrap();
        fs::write(skill_src.join("SKILL.md"), "# Test Skill").unwrap();

        // Create valid symlink
        let valid_link = agent_dir.join("spec");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&skill_src, &valid_link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&skill_src, &valid_link).unwrap();

        // 2. Create a broken symlink (points to non-existent path)
        let broken_link = agent_dir.join("broken");
        let non_existent = temp.join("non_existent");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&non_existent, &broken_link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&non_existent, &broken_link).unwrap();

        // 3. Create an orphaned symlink (points to valid path, but skill name not in config)
        let orphaned_src = temp
            .join("src_skills")
            .join("software-development")
            .join("orphaned");
        fs::create_dir_all(&orphaned_src).unwrap();
        fs::write(orphaned_src.join("SKILL.md"), "# Orphaned").unwrap();
        let orphaned_link = agent_dir.join("orphaned");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&orphaned_src, &orphaned_link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&orphaned_src, &orphaned_link).unwrap();

        // Run dry run clean on broken symlinks
        clean_symlinks(false, true, false, false, true, true, false).unwrap();
        assert!(broken_link.exists() || broken_link.is_symlink());

        // Clean broken symlinks (actually delete)
        clean_symlinks(false, true, false, false, false, true, false).unwrap();
        assert!(!broken_link.exists() && !broken_link.is_symlink());
        assert!(orphaned_link.exists() || orphaned_link.is_symlink());

        // Clean orphaned symlinks
        clean_symlinks(false, false, true, false, false, true, false).unwrap();
        assert!(!orphaned_link.exists() && !orphaned_link.is_symlink());
        assert!(valid_link.exists() || valid_link.is_symlink());

        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn global_ownership_includes_registry_dependencies_without_platform_home() {
        let temp = tempfile::tempdir().unwrap();
        for (name, dependency) in [
            ("alpha", "  skm-dependencies: 'team/beta@1.0.0'\n"),
            ("beta", ""),
        ] {
            let source = temp.path().join("team").join(name);
            fs::create_dir_all(&source).unwrap();
            fs::write(source.join("SKILL.md"), format!("---\nname: {name}\ndescription: test\nmetadata:\n  skm-version: '1.0.0'\n{dependency}---\n")).unwrap();
        }
        let config: SkillsConfig = serde_yaml::from_str("name: test\nagents: [codex]\nskills:\n  - {name: team/alpha, version: '1.0.0', source: default}\n").unwrap();
        let resolve = |skills: &[crate::config::SkillSpec], root: &Path| {
            linker::resolve_skill_dependency_closure_with(skills, root, |skill, root| {
                Ok(root.join(linker::validated_skill_path(&skill.name)?))
            })
        };
        let known =
            collect_declared_skill_names_with(Some(&config), temp.path(), true, resolve).unwrap();
        assert!(known.contains(&PathBuf::from("alpha")));
        assert!(known.contains(&PathBuf::from("beta")));
        assert!(known.contains(&PathBuf::from("team").join("beta")));
        fs::remove_dir_all(temp.path().join("team/beta")).unwrap();
        assert!(
            collect_declared_skill_names_with(Some(&config), temp.path(), true, resolve).is_err()
        );
    }

    #[test]
    fn unsafe_cleanup_roots_are_rejected_and_reset_does_not_follow_them() {
        let temp = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let real_source = tempfile::tempdir().unwrap();
        let root = temp.path().join("agent/skills");
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        linker::symlink_dir(real_source.path(), &external.path().join("owned")).unwrap();
        linker::symlink_dir(external.path(), &root).unwrap();
        assert!(validate_cleanup_root(temp.path(), &root).is_err());
        let mut items = Vec::new();
        collect_reset_symlinks(temp.path(), &root, "test", &BTreeSet::new(), &mut items).unwrap();
        assert!(items.is_empty());
        assert!(external.path().join("owned").is_symlink());
    }

    #[test]
    fn namespaced_pins_use_native_path_components() {
        let temp = tempfile::tempdir().unwrap();
        let skills = temp.path().join("skills");
        let skill_dir = skills.join("team").join("example");
        let version = skill_dir.join("v1.0.0");
        fs::create_dir_all(&version).unwrap();
        let config: SkillsConfig = serde_yaml::from_str("name: test\nagents: []\nskills:\n  - {name: team/example, version: '1.0.0', source: default}\n").unwrap();
        let protected = protected_skill_versions("default", &skills, &skill_dir, Some(&config));
        assert!(protected.contains(&canonical_or_original(&version)));
        let mut known = HashSet::new();
        insert_dev_skill_names(&mut known, ["team/example".to_string()]).unwrap();
        assert!(known.contains(&PathBuf::from("team").join("example")));
    }

    #[test]
    #[serial]
    fn global_orphan_cleanup_preserves_configured_skill_links() {
        let temp = temp_project();
        let _guard = CurrentDirGuard::new(&temp);
        let home_temp = temp.join("mock_home");
        fs::create_dir_all(&home_temp).unwrap();
        let _home_guard = EnvVarGuard::new("HOME", home_temp.to_str().unwrap());
        let _xdg_config_guard = EnvVarGuard::new(
            "XDG_CONFIG_HOME",
            home_temp.join(".config").to_str().unwrap(),
        );
        let _xdg_cache_guard =
            EnvVarGuard::new("XDG_CACHE_HOME", home_temp.join(".cache").to_str().unwrap());

        let source = home_temp.join(".skm/local-source");
        fs::create_dir_all(&source).unwrap();
        fs::write(
            source.join("SKILL.md"),
            "---\nname: spec\ndescription: test\n---\n",
        )
        .unwrap();
        let config = SkillsConfig {
            name: "test-project".to_string(),
            version: Some("0.1.0".to_string()),
            agents: vec!["claude".to_string()],
            skills: vec![crate::config::SkillSpec {
                name: "software-development/spec".to_string(),
                version: Some("latest".to_string()),
                source: None,
                path: Some(source.to_string_lossy().into_owned()),
                kind: None,
            }],
            registries: None,
            toolkit: None,
            bundles: Vec::new(),
            profiles: Vec::new(),
            plugins: Vec::new(),
            metadata: Default::default(),
        };
        BaseConfig::new().save().unwrap();
        config
            .save_to_file(home_temp.join(".skm/skills.yaml"))
            .unwrap();

        let target = home_temp.join(".claude/skills/software-development/spec");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        linker::symlink_dir(&source, &target).unwrap();
        let flat_target = home_temp.join(".claude/skills/spec");
        linker::symlink_dir(&source, &flat_target).unwrap();

        clean_symlinks(true, false, true, false, false, true, false).unwrap();

        assert!(target.is_symlink());
        assert!(flat_target.is_symlink());
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    #[serial]
    fn global_orphan_cleanup_removes_unconfigured_cached_skill_links() {
        let temp = temp_project();
        let _guard = CurrentDirGuard::new(&temp);
        let home_temp = temp.join("mock_home");
        fs::create_dir_all(&home_temp).unwrap();
        let _home_guard = EnvVarGuard::new("HOME", home_temp.to_str().unwrap());
        let _xdg_config_guard = EnvVarGuard::new(
            "XDG_CONFIG_HOME",
            home_temp.join(".config").to_str().unwrap(),
        );
        let _xdg_cache_guard =
            EnvVarGuard::new("XDG_CACHE_HOME", home_temp.join(".cache").to_str().unwrap());

        let config = SkillsConfig {
            name: "test-project".to_string(),
            version: Some("0.1.0".to_string()),
            agents: Vec::new(),
            skills: Vec::new(),
            registries: None,
            toolkit: None,
            bundles: Vec::new(),
            profiles: Vec::new(),
            plugins: Vec::new(),
            metadata: Default::default(),
        };
        BaseConfig::new().save().unwrap();
        config
            .save_to_file(home_temp.join(".skm/skills.yaml"))
            .unwrap();

        let source = home_temp.join(".cache/skm/registries/default/skills/unused/skill/latest");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("SKILL.md"), "# Cached but unconfigured\n").unwrap();
        let target = home_temp.join(".claude/skills/unused/skill");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        linker::symlink_dir(&source, &target).unwrap();

        clean_symlinks(true, false, true, false, false, true, false).unwrap();

        assert!(!target.is_symlink());
        assert!(source.exists());
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    #[serial]
    fn cleanup_and_reset_preserve_agent_skills_root_symlinks() {
        let temp = temp_project();
        let _guard = CurrentDirGuard::new(&temp);
        let home_temp = temp.join("mock_home");
        fs::create_dir_all(home_temp.join(".claude")).unwrap();
        let _home_guard = EnvVarGuard::new("HOME", home_temp.to_str().unwrap());
        let _xdg_config_guard = EnvVarGuard::new(
            "XDG_CONFIG_HOME",
            home_temp.join(".config").to_str().unwrap(),
        );
        let _xdg_cache_guard =
            EnvVarGuard::new("XDG_CACHE_HOME", home_temp.join(".cache").to_str().unwrap());

        let config = SkillsConfig {
            name: "test-project".to_string(),
            version: Some("0.1.0".to_string()),
            agents: Vec::new(),
            skills: Vec::new(),
            registries: None,
            toolkit: None,
            bundles: Vec::new(),
            profiles: Vec::new(),
            plugins: Vec::new(),
            metadata: Default::default(),
        };
        config.save_to_file(temp.join("skills.yaml")).unwrap();
        fs::create_dir_all(home_temp.join(".skm")).unwrap();
        config
            .save_to_file(home_temp.join(".skm/skills.yaml"))
            .unwrap();
        let external = temp.join("external-skills");
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("keep.txt"), "keep").unwrap();
        let skills_root = home_temp.join(".claude/skills");
        linker::symlink_dir(&external, &skills_root).unwrap();

        assert!(clean_symlinks(true, false, true, false, false, true, false).is_err());
        reset(false, false, true, false, false, None, false, true).unwrap();

        assert!(skills_root.is_symlink());
        assert_eq!(
            fs::read_to_string(external.join("keep.txt")).unwrap(),
            "keep"
        );
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    #[serial]
    fn orphan_cleanup_without_project_config_fails_without_writes() {
        let temp = temp_project();
        let _guard = CurrentDirGuard::new(&temp);
        let target = temp.join(".agents/skills/orphan");
        let source = temp.join("source");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        linker::symlink_dir(&source, &target).unwrap();

        let error = clean_symlinks(false, false, true, false, false, true, false).unwrap_err();

        assert!(error.to_string().contains("without skills.yaml"));
        assert!(target.is_symlink());
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    #[serial]
    fn test_clean_cache() {
        let temp = temp_project();
        let _guard = CurrentDirGuard::new(&temp);
        let home_temp = temp.join("mock_home");
        fs::create_dir_all(&home_temp).unwrap();
        let _home_guard = EnvVarGuard::new("HOME", home_temp.to_str().unwrap());
        let _xdg_config_guard = EnvVarGuard::new(
            "XDG_CONFIG_HOME",
            home_temp.join(".config").to_str().unwrap(),
        );
        let _xdg_cache_guard =
            EnvVarGuard::new("XDG_CACHE_HOME", home_temp.join(".cache").to_str().unwrap());

        // Create base config to register registry
        let cache_dir = get_cache_dir().unwrap().join("registries").join("default");
        let mut base_config = BaseConfig::new();
        base_config
            .registries
            .insert("default".into(), cache_dir.to_string_lossy().into_owned());
        base_config.save().unwrap();

        // Create default registry cache directory
        let skills_dir = cache_dir
            .join("skills")
            .join("software-development")
            .join("spec");
        fs::create_dir_all(&skills_dir).unwrap();

        // Create a few version directories
        let v1 = skills_dir.join("v1");
        let v2 = skills_dir.join("v2");
        let v3 = skills_dir.join("v3");
        fs::create_dir_all(&v1).unwrap();
        fs::create_dir_all(&v2).unwrap();
        fs::create_dir_all(&v3).unwrap();
        fs::write(v1.join("SKILL.md"), "# Version 1").unwrap();
        fs::write(v2.join("SKILL.md"), "# Version 2").unwrap();
        fs::write(v3.join("SKILL.md"), "# Version 3").unwrap();

        // Verify cache stats works and doesn't fail
        show_cache_stats(None).unwrap();

        // Clean cache - keep 2 versions (v1, v2, v3). We keep the 2 most recent.
        clean_cache(true, true, 2, false, true, false, false, None).unwrap();
        let versions_count = fs::read_dir(&skills_dir).unwrap().count();
        assert_eq!(versions_count, 2);

        // Now clean all caches
        clean_cache(true, false, 0, false, true, false, false, None).unwrap();
        assert!(!cache_dir.exists());

        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    #[serial]
    fn old_version_cleanup_preserves_alias_and_manifest_pins() {
        let temp = temp_project();
        let _guard = CurrentDirGuard::new(&temp);
        let home_temp = temp.join("mock_home");
        fs::create_dir_all(&home_temp).unwrap();
        let _home_guard = EnvVarGuard::new("HOME", home_temp.to_str().unwrap());
        let _xdg_config_guard = EnvVarGuard::new(
            "XDG_CONFIG_HOME",
            home_temp.join(".config").to_str().unwrap(),
        );
        let _xdg_cache_guard =
            EnvVarGuard::new("XDG_CACHE_HOME", home_temp.join(".cache").to_str().unwrap());
        let mut base_config = BaseConfig::new();
        base_config.registries.insert(
            "default".into(),
            get_cache_dir()
                .unwrap()
                .join("registries/default")
                .to_string_lossy()
                .into_owned(),
        );
        base_config.save().unwrap();

        let skill_dir = get_cache_dir()
            .unwrap()
            .join("registries/default/skills/software-development/spec");
        for version in ["v1.0.0", "v2.0.0", "v3.0.0"] {
            let version_dir = skill_dir.join(version);
            fs::create_dir_all(&version_dir).unwrap();
            fs::write(version_dir.join("SKILL.md"), format!("# {version}\n")).unwrap();
        }
        linker::symlink_dir(&skill_dir.join("v1.0.0"), &skill_dir.join("latest")).unwrap();

        let config = SkillsConfig {
            name: "pinned-project".to_string(),
            version: Some("0.1.0".to_string()),
            agents: Vec::new(),
            skills: vec![crate::config::SkillSpec {
                name: "software-development/spec".to_string(),
                version: Some("v2.0.0".to_string()),
                source: Some("default".to_string()),
                path: None,
                kind: None,
            }],
            registries: None,
            toolkit: None,
            bundles: Vec::new(),
            profiles: Vec::new(),
            plugins: Vec::new(),
            metadata: Default::default(),
        };
        config.save_to_file(temp.join("skills.yaml")).unwrap();

        let candidates =
            find_old_version_candidates(&["default".to_string()], 0, Some(&config), false).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].0, skill_dir.join("v3.0.0"));
        assert_eq!(
            candidates.iter().map(|(_, size)| size).sum::<u64>(),
            calculate_directory_size(&skill_dir.join("v3.0.0")).unwrap()
        );

        clean_old_versions(&["default".to_string()], 0, true, true, false).unwrap();
        assert!(skill_dir.join("v3.0.0").exists());

        clean_old_versions(&["default".to_string()], 0, false, true, false).unwrap();

        assert!(skill_dir.join("v1.0.0").exists());
        assert!(skill_dir.join("v2.0.0").exists());
        assert!(!skill_dir.join("v3.0.0").exists());
        assert!(skill_dir.join("latest").is_symlink());

        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    #[serial]
    fn test_reset() {
        let temp = temp_project();
        let _guard = CurrentDirGuard::new(&temp);
        let home_temp = temp.join("mock_home");
        fs::create_dir_all(&home_temp).unwrap();
        let _home_guard = EnvVarGuard::new("HOME", home_temp.to_str().unwrap());
        let _xdg_config_guard = EnvVarGuard::new(
            "XDG_CONFIG_HOME",
            home_temp.join(".config").to_str().unwrap(),
        );
        let _xdg_cache_guard =
            EnvVarGuard::new("XDG_CACHE_HOME", home_temp.join(".cache").to_str().unwrap());

        // Create base config
        let base_config = BaseConfig::new();
        base_config.save().unwrap();
        let global_config_path = get_base_config_path().unwrap();
        assert!(global_config_path.exists());

        // Create skills.yaml in project dir
        let config = SkillsConfig {
            name: "test-project".to_string(),
            version: Some("0.1.0".to_string()),
            agents: vec!["claude".to_string()],
            skills: vec![],
            registries: None,
            toolkit: None,
            bundles: Vec::new(),
            profiles: Vec::new(),
            plugins: Vec::new(),
            metadata: Default::default(),
        };
        let project_config_path = temp.join("skills.yaml");
        config.save_to_file(&project_config_path).unwrap();
        assert!(project_config_path.exists());

        // Create cache dir
        let cache_dir = get_cache_dir().unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        assert!(cache_dir.exists());

        // Create global & project agent symlink directory (simulated)
        let global_agent_dir = home_temp.join(".claude").join("skills");
        fs::create_dir_all(&global_agent_dir).unwrap();
        fs::write(global_agent_dir.join("keep.txt"), "keep").unwrap();
        let global_source = temp.join("global-source");
        fs::create_dir_all(&global_source).unwrap();
        let global_link = global_agent_dir.join("managed-skill");
        linker::symlink_dir(&global_source, &global_link).unwrap();
        assert!(global_agent_dir.exists());

        let project_agent_dir = temp.join(".claude").join("skills");
        fs::create_dir_all(&project_agent_dir).unwrap();
        fs::write(project_agent_dir.join("keep.txt"), "keep").unwrap();
        let project_source = temp.join("project-source");
        fs::create_dir_all(&project_source).unwrap();
        let project_link = project_agent_dir.join("managed-skill");
        linker::symlink_dir(&project_source, &project_link).unwrap();
        assert!(project_agent_dir.exists());

        // Run reset on config files (with backup)
        let backup_dir = temp.join("backups");
        reset(
            true,
            false,
            false,
            false,
            true,
            Some(backup_dir.to_str().unwrap().to_string()),
            false,
            true,
        )
        .unwrap();

        // Global settings are reset to defaults; project configuration is deleted.
        assert!(global_config_path.exists());
        assert_eq!(BaseConfig::load().unwrap().default_registry, "default");
        assert!(!project_config_path.exists());
        // Backup files should exist in backup_dir
        assert!(backup_dir.exists());

        // Run reset on remaining (cache and symlinks)
        reset(false, true, true, false, false, None, false, true).unwrap();
        assert!(!cache_dir.exists());
        assert!(!global_link.is_symlink());
        assert!(!project_link.is_symlink());
        assert_eq!(
            fs::read_to_string(global_agent_dir.join("keep.txt")).unwrap(),
            "keep"
        );
        assert_eq!(
            fs::read_to_string(project_agent_dir.join("keep.txt")).unwrap(),
            "keep"
        );

        fs::remove_dir_all(temp).unwrap();
    }
}
