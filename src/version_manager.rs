use crate::config::SkillsConfig;
use crate::config_manager::BaseConfig;
use crate::installer;
use crate::linker;
use crate::registry;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Compare two version strings semantically
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    if a == "latest" {
        if b == "latest" {
            Ordering::Equal
        } else {
            Ordering::Greater
        }
    } else if b == "latest" {
        Ordering::Less
    } else {
        compare_semver_strings(a, b)
    }
}

fn split_pre(s: &str) -> (&str, Option<&str>) {
    if let Some(idx) = s.find('-') {
        (&s[..idx], Some(&s[idx + 1..]))
    } else {
        (s, None)
    }
}

/// Compare two semver-like strings
fn compare_semver_strings(a: &str, b: &str) -> Ordering {
    let a_clean = a.strip_prefix('v').unwrap_or(a);
    let b_clean = b.strip_prefix('v').unwrap_or(b);

    let (a_ver, a_pre) = split_pre(a_clean);
    let (b_ver, b_pre) = split_pre(b_clean);

    let a_parts: Vec<&str> = a_ver.split('.').collect();
    let b_parts: Vec<&str> = b_ver.split('.').collect();

    for i in 0..std::cmp::max(a_parts.len(), b_parts.len()) {
        let a_part = a_parts.get(i).copied().unwrap_or("0");
        let b_part = b_parts.get(i).copied().unwrap_or("0");

        let a_num = a_part.parse::<u64>().ok();
        let b_num = b_part.parse::<u64>().ok();

        match (a_num, b_num) {
            (Some(an), Some(bn)) => {
                if an != bn {
                    return an.cmp(&bn);
                }
            }
            _ => {
                if a_part != b_part {
                    return a_part.cmp(b_part);
                }
            }
        }
    }

    match (a_pre, b_pre) {
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(ap), Some(bp)) => ap.cmp(bp),
        (None, None) => Ordering::Equal,
    }
}

/// Check if a version is a prerelease
pub fn is_prerelease(version: &str) -> bool {
    version.contains("-alpha")
        || version.contains("-beta")
        || version.contains("-rc")
        || version.contains("-pre")
        || version.contains("+dev")
}

/// List all available versions for a skill from a registry
pub fn list_skill_versions(
    skill_name: &str,
    registry_name: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    list_skill_versions_at(skill_name, registry_name, &std::env::current_dir()?)
}

fn list_skill_versions_at(
    skill_name: &str,
    registry_name: &str,
    manifest_root: &Path,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let registry_path = linker::effective_registry_path(registry_name, manifest_root)?;

    let skill_path = registry_path
        .join("skills")
        .join(linker::validated_skill_path(skill_name)?);

    if !skill_path.exists() {
        return Err(format!(
            "Skill '{}' not found in registry '{}'",
            skill_name, registry_name
        )
        .into());
    }

    let mut versions = Vec::new();

    for entry in fs::read_dir(&skill_path)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if name.starts_with('v') || name == "latest" {
                    versions.push(name.to_string());
                }
            }
        }
    }

    // Sort versions descending (newest first)
    versions.sort_by(|a, b| compare_versions(b, a));

    Ok(versions)
}

fn newest_published_version(versions: &[String], include_pre: bool) -> Option<&str> {
    versions
        .iter()
        .filter(|version| version.as_str() != "latest")
        .filter(|version| include_pre || !is_prerelease(version))
        .map(String::as_str)
        .next()
}

type BundleChanges = Vec<(String, Vec<String>)>;

/// Compare resolved bundle members with the installed lock, including transitive dependencies.
pub(crate) fn bundle_changes(
    config: &SkillsConfig,
    project: &Path,
) -> Result<BundleChanges, Box<dyn std::error::Error>> {
    let lock = installer::read_regular_optional(&project.join(installer::LOCKFILE_NAME))?
        .as_deref()
        .map(|bytes| installer::parse_lock(bytes, installer::LegacyLockKind::Skills))
        .transpose()?
        .unwrap_or(serde_yaml::Value::Null);
    let locked = lock.get("bundles").and_then(|v| v.as_sequence());
    let mut changes = Vec::new();
    for entry in linker::resolve_entries(&config.skills, project)? {
        if let linker::ResolvedEntry::Bundle {
            spec,
            members,
            resolved_version,
        } = entry
        {
            let old = locked.and_then(|entries| {
                entries
                    .iter()
                    .find(|v| v.get("name").and_then(|v| v.as_str()) == Some(&spec.name))
            });
            let old_members: std::collections::BTreeMap<String, String> = old
                .and_then(|v| v.get("members"))
                .and_then(|v| v.as_sequence())
                .into_iter()
                .flatten()
                .filter_map(|v| {
                    Some((
                        v.get("name")?.as_str()?.to_string(),
                        v.get("version")?.as_str()?.to_string(),
                    ))
                })
                .collect();
            let new_members: std::collections::BTreeMap<String, String> = members
                .iter()
                .map(|s| {
                    (
                        s.name.clone(),
                        s.version.clone().unwrap_or_else(|| "latest".into()),
                    )
                })
                .collect();
            let mut details = Vec::new();
            if let Some(old) = old {
                let previous = old.get("resolved_version").and_then(|v| v.as_str());
                if previous != resolved_version.as_deref() {
                    details.push(format!(
                        "release: {} -> {}",
                        previous.unwrap_or("unversioned"),
                        resolved_version.as_deref().unwrap_or("unversioned")
                    ));
                }
            }
            if old.is_none() {
                details.push("not recorded in lockfile".to_string());
            }
            for (name, version) in &new_members {
                match old_members.get(name) {
                    None => details.push(format!("added {name}@{version}")),
                    Some(old) if old != version => {
                        details.push(format!("{name}: {old} -> {version}"))
                    }
                    _ => {}
                }
            }
            for name in old_members
                .keys()
                .filter(|name| !new_members.contains_key(*name))
            {
                details.push(format!("removed {name}"));
            }
            if !details.is_empty() {
                changes.push((spec.name, details));
            }
        }
    }
    Ok(changes)
}

/// Report newer versions for pinned registry skills without changing the manifest.
pub fn show_outdated(
    config_path: &Path,
    skill_name: Option<&str>,
    refresh: bool,
    include_pre: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let config = SkillsConfig::load_from_file(config_path)?;
    if let Some(name) = skill_name {
        linker::validate_skill_name(name)?;
        if !config.skills.iter().any(|skill| skill.name == name) {
            return Err(format!("Skill '{name}' not found in configuration").into());
        }
    }

    let project = config_path.parent().unwrap_or_else(|| Path::new("."));
    let base = if refresh {
        installer::preflight_delivery_lock(&config, project)?;
        Some(BaseConfig::load()?)
    } else {
        None
    };
    let mut refreshed = HashSet::new();
    let mut outdated = 0;
    if refresh {
        for skill in config
            .skills
            .iter()
            .filter(|s| s.is_bundle() && skill_name.is_none_or(|name| name == s.name))
        {
            let source = skill
                .source
                .as_deref()
                .ok_or("Bundle requires an explicit registry source")?;
            if refreshed.insert(source.to_string()) {
                let url = config
                    .registries
                    .as_ref()
                    .and_then(|registries| registries.get(source))
                    .or_else(|| base.as_ref().and_then(|base| base.registries.get(source)))
                    .ok_or_else(|| format!("Registry '{source}' not found in configuration"))?;
                registry::refresh_from_url_at(source, url, project)?;
            }
        }
    }
    // Alias drift compares the installed lock to current registry state.
    let mut aliases = config.clone();
    aliases.skills.retain(|s| {
        s.is_bundle()
            && skill_name.is_none_or(|name| name == s.name)
            && matches!(
                s.version.as_deref(),
                None | Some("latest") | Some("default")
            )
    });
    if !aliases.skills.is_empty() {
        for (name, details) in bundle_changes(&aliases, project)? {
            println!("{name}: {}", details.join(", "));
            outdated += 1;
        }
    }
    // Exact-pin availability compares the selected release itself to latest,
    // independent of whichever release happens to be installed in the lock.
    for skill in config
        .skills
        .iter()
        .filter(|s| s.is_bundle() && skill_name.is_none_or(|name| name == s.name))
    {
        let selected = match skill.version.as_deref() {
            None | Some("latest") | Some("default") => continue,
            Some(version) => version,
        };
        let current = linker::resolve_entries(std::slice::from_ref(skill), project)?;
        let mut newest = skill.clone();
        newest.version = Some("latest".into());
        let newest = linker::resolve_entries(&[newest], project)?;
        let bundle =
            |entries: Vec<linker::ResolvedEntry>| -> Result<_, Box<dyn std::error::Error>> {
                entries
                    .into_iter()
                    .find_map(|entry| match entry {
                        linker::ResolvedEntry::Bundle {
                            members,
                            resolved_version,
                            ..
                        } => Some((members, resolved_version)),
                        _ => None,
                    })
                    .ok_or_else(|| "Bundle resolution missing".into())
            };
        let (old_members, _) = bundle(current)?;
        let (new_members, latest_version) = bundle(newest)?;
        let Some(latest_version) = latest_version else {
            continue;
        };
        if compare_versions(&latest_version, selected) != Ordering::Greater {
            continue;
        }
        let old: std::collections::BTreeMap<_, _> = old_members
            .into_iter()
            .map(|s| (s.name, s.version.unwrap_or_else(|| "latest".into())))
            .collect();
        let new: std::collections::BTreeMap<_, _> = new_members
            .into_iter()
            .map(|s| (s.name, s.version.unwrap_or_else(|| "latest".into())))
            .collect();
        let mut details = Vec::new();
        for (name, version) in &new {
            match old.get(name) {
                None => details.push(format!("added {name}@{version}")),
                Some(previous) if previous != version => {
                    details.push(format!("{name}: {previous} -> {version}"))
                }
                _ => {}
            }
        }
        for name in old.keys().filter(|name| !new.contains_key(*name)) {
            details.push(format!("removed {name}"));
        }
        let changes = if details.is_empty() {
            String::new()
        } else {
            format!("; {}", details.join(", "))
        };
        println!("{}: newer release {selected} -> {latest_version}{changes} (use 'skm skill use {}@<version>' to change the pin)", skill.name, skill.name);
        outdated += 1;
    }
    for skill in config
        .skills
        .iter()
        .filter(|skill| skill_name.is_none_or(|name| skill.name == name))
    {
        if skill.is_bundle() {
            continue;
        }
        if skill.path.is_some() {
            println!("{}: local skill (no registry version)", skill.name);
            continue;
        }
        let current = skill.version.as_deref().unwrap_or("latest");
        if current == "latest" {
            println!("{}: follows latest", skill.name);
            continue;
        }
        let source = skill.source.as_deref().unwrap_or("default");
        if refreshed.insert(source.to_string()) && refresh {
            let url = config
                .registries
                .as_ref()
                .and_then(|registries| registries.get(source))
                .or_else(|| base.as_ref().and_then(|base| base.registries.get(source)))
                .ok_or_else(|| format!("Registry '{source}' not found in configuration"))?;
            registry::refresh_from_url_at(source, url, project)?;
        }
        let versions = list_skill_versions_at(&skill.name, source, project)?;
        match newest_published_version(&versions, include_pre) {
            Some(latest) if compare_versions(latest, current) == Ordering::Greater => {
                println!("{}: {} -> {} ({})", skill.name, current, latest, source);
                outdated += 1;
            }
            Some(latest) => println!(
                "{}: current at {} (newest: {})",
                skill.name, current, latest
            ),
            None => println!("{}: no published versions found ({})", skill.name, source),
        }
    }
    println!("{outdated} skill(s) have newer versions");
    Ok(())
}

/// List all versions available for a skill and print them
pub fn list_versions_cmd(
    skill_name: &str,
    registry_name: Option<&str>,
    stable_only: bool,
    include_pre: bool,
    limit: usize,
    json_output: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let default_registry;
    let registry = if let Some(name) = registry_name {
        name
    } else {
        default_registry = BaseConfig::load()?.default_registry;
        &default_registry
    };
    let mut versions = list_skill_versions(skill_name, registry)?;

    if stable_only {
        versions.retain(|v| !is_prerelease(v));
    }

    if !include_pre {
        versions.retain(|v| !is_prerelease(v));
    }

    if versions.len() > limit {
        versions.truncate(limit);
    }

    if json_output {
        let output = serde_json::json!({
            "skill": skill_name,
            "registry": registry,
            "versions": versions,
            "latest": versions.first().map(|s| s.as_str()).unwrap_or("latest"),
            "count": versions.len()
        });
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("{}:", skill_name);
        if versions.is_empty() {
            println!("  No versions found.");
        } else {
            for (idx, version) in versions.iter().enumerate() {
                if idx == 0 {
                    println!("  {} (latest)", version);
                } else {
                    println!("  {}", version);
                }
            }
            if let Some(latest) = versions.first() {
                println!(
                    "\n{} versions found. Use `skm skill use {}@{}` to switch.",
                    versions.len(),
                    skill_name,
                    latest
                );
            }
        }
    }

    Ok(())
}

// Patch only the requested pins so publisher fields on entries survive edits.
fn updated_manifest(
    original: &[u8],
    changes: &[(String, String)],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut document: serde_yaml::Value = serde_yaml::from_slice(original)?;
    let entries = document
        .get_mut("skills")
        .and_then(|v| v.as_sequence_mut())
        .ok_or("skills must be a YAML sequence")?;
    for (name, version) in changes {
        let entry = entries
            .iter_mut()
            .find(|entry| entry.get("name").and_then(|v| v.as_str()) == Some(name))
            .ok_or("Skill disappeared from manifest")?;
        entry
            .as_mapping_mut()
            .ok_or("Skill must be a mapping")?
            .insert(
                serde_yaml::Value::String("version".into()),
                serde_yaml::Value::String(version.clone()),
            );
    }
    Ok(serde_yaml::to_string(&document)?.into_bytes())
}

/// Update a skill to a specific version
pub fn use_version(
    skill_name: &str,
    version: &str,
    config_path: &Path,
    global: bool,
    yes: bool,
    dry_run: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let original = fs::read(config_path)?;
    let mut config: SkillsConfig = serde_yaml::from_slice(&original)?;
    config.validate_plugins()?;
    let project_root = config_path.parent().unwrap_or_else(|| Path::new("."));
    let previous_lock = installer::preflight_delivery_lock(&config, project_root)?;

    // Find and update the skill
    let skill_index = config
        .skills
        .iter()
        .position(|s| s.name == skill_name)
        .ok_or_else(|| format!("Skill '{}' not found in configuration", skill_name))?;

    if config.skills[skill_index].is_bundle() {
        if global {
            return Err("published bundles are project-only".into());
        }
        config.skills[skill_index].version = Some(version.to_string());
        let project = config_path.parent().unwrap_or_else(|| Path::new("."));
        let updated = serde_yaml::to_string(&config)?.into_bytes();
        let plan = installer::prepare(&config, project, false, Some((original, updated)))?;
        plan.print(false)?;
        if dry_run {
            return Ok(());
        }
        if !yes {
            print!("Update bundle selection? [y/N] ");
            io::stdout().flush()?;
            let mut answer = String::new();
            io::stdin().read_line(&mut answer)?;
            if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                return Ok(());
            }
        }
        return plan.apply();
    }

    // Verify version exists in the registry
    let registry = config.skills[skill_index]
        .source
        .as_deref()
        .unwrap_or("default");
    let available_versions = list_skill_versions_at(
        skill_name,
        registry,
        config_path.parent().unwrap_or_else(|| Path::new(".")),
    )?;
    if !available_versions.contains(&version.to_string()) && version != "latest" {
        return Err(format!(
            "Version '{}' not found for skill '{}' in registry '{}'. Available versions: {}",
            version,
            skill_name,
            registry,
            available_versions.join(", ")
        )
        .into());
    }

    let old_version = config.skills[skill_index]
        .version
        .as_deref()
        .unwrap_or("latest");

    if global {
        config.skills[skill_index].version = Some(version.to_string());
        let updated =
            updated_manifest(&original, &[(skill_name.to_string(), version.to_string())])?;
        let project = config_path.parent().unwrap_or_else(|| Path::new("."));
        let plan = installer::prepare(&config, project, true, Some((original, updated)))?;
        plan.print(false)?;
        if dry_run {
            return Ok(());
        }
        if !yes {
            print!("Update skill selection? [y/N] ");
            io::stdout().flush()?;
            let mut response = String::new();
            io::stdin().read_line(&mut response)?;
            if !matches!(response.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                return Ok(());
            }
        }
        return plan.apply();
    }

    if dry_run {
        println!(
            "Would update '{}' from {} to version '{}'",
            skill_name, old_version, version
        );
        let project_root = config_path.parent().unwrap_or_else(|| Path::new("."));
        for target in linker::resolve_agent_skill_targets(&config.agents, project_root, global)? {
            let old_path = linker::get_skill_target_path(&target.path, skill_name)?;
            // Temporarily set version to resolve the new path
            let mut skill_temp = config.skills[skill_index].clone();
            skill_temp.version = Some(version.to_string());
            let new_path = linker::resolve_skill_source_dir(&skill_temp, project_root)?;
            println!(
                "Would relink for agents '{}': {} -> {}",
                target.agents.join(", "),
                old_path.display(),
                new_path.display()
            );
        }
        return Ok(());
    }

    if !yes {
        print!(
            "Are you sure you want to switch skill '{}' from {} to version '{}'? [y/N] ",
            skill_name, old_version, version
        );
        std::io::stdout().flush()?;

        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;

        if !matches!(input.trim().to_lowercase().as_str(), "y" | "yes") {
            println!("Cancelled.");
            return Ok(());
        }
    }

    println!(
        "Updating '{}' from {} to {}",
        skill_name, old_version, version
    );

    if installer::read_regular_optional(&project_root.join(installer::LOCKFILE_NAME))?
        != previous_lock
    {
        return Err("skills.lock.yaml changed during version selection; retry".into());
    }

    // Save updated configuration
    let pin_changed = config.skills[skill_index].version.as_deref() != Some(version);
    config.skills[skill_index].version = Some(version.to_string());
    config.save_to_file(config_path)?;

    // Re-link the skill with new version
    linker::link_skill(
        &config.skills[skill_index],
        project_root,
        &config.agents,
        global,
    )?;

    if pin_changed {
        installer::sync_existing_lock(config_path, project_root)?;
    }

    println!("Done. Skill now using {}", version);

    Ok(())
}

/// Update a skill to its latest version
pub fn update_to_latest(
    skill_name: &str,
    config_path: &Path,
    global: bool,
    pre: bool,
    yes: bool,
    dry_run: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    // Get current config
    let original = fs::read(config_path)?;
    let config: SkillsConfig = serde_yaml::from_slice(&original)?;
    config.validate_plugins()?;
    let project = config_path.parent().unwrap_or_else(|| Path::new("."));
    installer::preflight_delivery_lock(&config, project)?;
    for skill in &config.skills {
        skill.validate_kind()?;
    }

    // Find the skill
    let skill = config
        .skills
        .iter()
        .find(|s| s.name == skill_name)
        .ok_or_else(|| format!("Skill '{}' not found in configuration", skill_name))?;

    if skill.is_bundle() {
        return upgrade_bundles(
            &config,
            skill_name,
            config_path,
            global,
            yes,
            dry_run,
            original,
        );
    }
    let registry = skill.source.as_deref().unwrap_or("default");

    // List versions and find latest
    let versions = list_skill_versions_at(
        skill_name,
        registry,
        config_path.parent().unwrap_or_else(|| Path::new(".")),
    )?;
    let latest = newest_published_version(&versions, pre)
        .ok_or_else(|| format!("No versions found for skill '{}'", skill_name))?;

    // Check if we are already at the latest version
    let current_version = skill.version.as_deref().unwrap_or("latest");
    if current_version == "latest" {
        println!("Skill '{}' already follows latest.", skill_name);
        return Ok(());
    }
    if compare_versions(latest, current_version) != Ordering::Greater {
        println!(
            "Skill '{}' is already at or beyond the newest cached version (current: {}, newest: {}).",
            skill_name, current_version, latest
        );
        return Ok(());
    }

    // Use the latest version
    use_version(skill_name, latest, config_path, global, yes, dry_run)
}

fn print_bundle_pin_guidance(config: &SkillsConfig) {
    for skill in config.skills.iter().filter(|s| s.is_bundle()) {
        if !matches!(
            skill.version.as_deref(),
            None | Some("latest") | Some("default")
        ) {
            println!(
                "{}: exact bundle pin preserved; use 'skm skill use {}@<version>' to change it",
                skill.name, skill.name
            );
        }
    }
}

fn upgrade_bundles(
    config: &SkillsConfig,
    selected_name: &str,
    config_path: &Path,
    global: bool,
    yes: bool,
    dry_run: bool,
    original: Vec<u8>,
) -> Result<(), Box<dyn std::error::Error>> {
    if global {
        return Err("published bundles are project-only".into());
    }
    let project = config_path.parent().unwrap_or_else(|| Path::new("."));
    let mut selected = config.clone();
    selected
        .skills
        .retain(|skill| skill.is_bundle() && skill.name == selected_name);
    print_bundle_pin_guidance(&selected);
    let changes = bundle_changes(&selected, project)?;
    if changes.is_empty() {
        println!("Bundles are current.");
        return Ok(());
    }
    for (name, details) in &changes {
        println!("{name}: {}", details.join(", "));
    }
    let plan = installer::prepare_named_bundle(config, project, selected_name, original)?;
    plan.print(false)?;
    if dry_run {
        return Ok(());
    }
    if !yes {
        print!("Upgrade bundles? [y/N] ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Ok(());
        }
    }
    plan.apply()
}

/// Upgrade all exact registry pins from the local cache as one transaction.
pub fn upgrade_all(
    config_path: &Path,
    global: bool,
    pre: bool,
    yes: bool,
    dry_run: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let metadata = fs::symlink_metadata(config_path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("skills.yaml must be a regular file".into());
    }
    let original = fs::read(config_path)?;
    let mut config: SkillsConfig = serde_yaml::from_slice(&original)?;
    config.validate_plugins()?;
    let project = config_path.parent().unwrap_or_else(|| Path::new("."));
    installer::preflight_delivery_lock(&config, project)?;
    let mut changes = Vec::new();
    for skill in &mut config.skills {
        if skill.is_bundle() {
            continue;
        }
        if skill.path.is_some() {
            continue;
        }
        let current = skill.version.as_deref().unwrap_or("latest");
        if current == "latest" {
            continue;
        }
        let source = skill.source.as_deref().unwrap_or("default");
        let versions = list_skill_versions_at(
            &skill.name,
            source,
            config_path.parent().unwrap_or_else(|| Path::new(".")),
        )?;
        if let Some(newest) = newest_published_version(&versions, pre) {
            if compare_versions(newest, current) == Ordering::Greater {
                changes.push((skill.name.clone(), current.to_string(), newest.to_string()));
                skill.version = Some(newest.to_string());
            }
        }
    }
    print_bundle_pin_guidance(&config);
    let bundle_drift = if config.skills.iter().any(|s| s.is_bundle()) {
        bundle_changes(&config, project)?
    } else {
        Vec::new()
    };
    if changes.is_empty() && bundle_drift.is_empty() {
        println!("All pinned registry skills are current in the local cache.");
        return Ok(());
    }
    if global && !bundle_drift.is_empty() {
        return Err("published bundles are project-only".into());
    }
    let updated = if changes.is_empty() {
        original.clone()
    } else {
        updated_manifest(
            &original,
            &changes
                .iter()
                .map(|(name, _, new)| (name.clone(), new.clone()))
                .collect::<Vec<_>>(),
        )?
    };
    let plan = installer::prepare(&config, project, global, Some((original, updated)))?;
    for (name, details) in &bundle_drift {
        println!("  {name}: {}", details.join(", "));
    }
    println!("Skill upgrades:");
    for (name, old, new) in &changes {
        println!("  {name}: {old} -> {new}");
    }
    plan.print(false)?;
    if dry_run {
        return Ok(());
    }
    if !yes {
        print!("Upgrade {} skill(s)? [y/N] ", changes.len());
        io::stdout().flush()?;
        let mut response = String::new();
        io::stdin().read_line(&mut response)?;
        if !matches!(response.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Cancelled.");
            return Ok(());
        }
    }
    plan.apply()?;
    println!("Upgraded {} skill(s).", changes.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SkillSpec;

    #[test]
    fn test_compare_semver_strings() {
        assert_eq!(compare_semver_strings("1.0.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_semver_strings("v1.0.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_semver_strings("1.1.0", "1.0.0"), Ordering::Greater);
        assert_eq!(compare_semver_strings("1.0.0", "1.1.0"), Ordering::Less);
        assert_eq!(
            compare_semver_strings("1.0.0-alpha", "1.0.0"),
            Ordering::Less
        );
        assert_eq!(
            compare_semver_strings("1.0.0", "1.0.0-alpha"),
            Ordering::Greater
        );
        assert_eq!(
            compare_semver_strings("1.0.0-alpha", "1.0.0-beta"),
            Ordering::Less
        );
        assert_eq!(compare_semver_strings("1.2", "1.2.0"), Ordering::Equal);
    }

    #[test]
    fn test_compare_versions() {
        assert_eq!(compare_versions("latest", "v1.0.0"), Ordering::Greater);
        assert_eq!(compare_versions("v1.0.0", "latest"), Ordering::Less);
        assert_eq!(compare_versions("latest", "latest"), Ordering::Equal);
    }

    #[test]
    fn test_is_prerelease() {
        assert!(is_prerelease("1.0.0-alpha"));
        assert!(is_prerelease("v1.0.0-beta.1"));
        assert!(is_prerelease("2.0.0-rc1"));
        assert!(!is_prerelease("1.0.0"));
        assert!(!is_prerelease("v2.1.3"));
    }

    fn unique_name() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("skm-version-test-{}-{}", std::process::id(), unique)
    }

    #[test]
    fn test_list_use_update_integration() {
        let unique = unique_name();
        let temp_dir = std::env::temp_dir().join(&unique);
        fs::create_dir_all(&temp_dir).unwrap();

        // Save original env vars
        let original_home = std::env::var("HOME").ok();
        let original_dir = std::env::current_dir().unwrap();

        // Set mock home to temp_dir
        std::env::set_var("HOME", &temp_dir);
        std::env::set_current_dir(&temp_dir).unwrap();

        // Create a mock registry structure
        let registry_path = temp_dir
            .join(".cache")
            .join("skm")
            .join("registries")
            .join("default");
        let skill_reg_path = registry_path.join("skills").join("test-skill");
        fs::create_dir_all(skill_reg_path.join("v1.0.0")).unwrap();
        fs::create_dir_all(skill_reg_path.join("v1.1.0")).unwrap();
        fs::create_dir_all(skill_reg_path.join("latest")).unwrap();
        fs::write(skill_reg_path.join("v1.0.0").join("SKILL.md"), "# v1.0.0").unwrap();
        fs::write(skill_reg_path.join("v1.1.0").join("SKILL.md"), "# v1.1.0").unwrap();
        fs::write(skill_reg_path.join("latest").join("SKILL.md"), "# latest").unwrap();

        BaseConfig {
            default_registry: "default".into(),
            registries: std::collections::HashMap::from([(
                "default".into(),
                registry_path.to_string_lossy().into_owned(),
            )]),
            check_for_updates: false,
        }
        .save()
        .unwrap();

        // 1. Test list_skill_versions
        let versions = list_skill_versions("test-skill", "default").unwrap();
        assert_eq!(versions, vec!["latest", "v1.1.0", "v1.0.0"]);

        // Create mock skills.yaml
        let config_path = temp_dir.join("skills.yaml");
        let mock_config = SkillsConfig {
            name: "test-proj".to_string(),
            version: Some("0.1.0".to_string()),
            registries: None,
            agents: vec!["claude".to_string()],
            skills: vec![SkillSpec {
                name: "test-skill".to_string(),
                version: Some("v1.0.0".to_string()),
                source: Some("default".to_string()),
                path: None,
                kind: None,
            }],
            toolkit: None,
            bundles: Vec::new(),
            profiles: Vec::new(),
            plugins: Vec::new(),
            metadata: Default::default(),
        };
        mock_config.save_to_file(&config_path).unwrap();

        // Mock BaseConfig
        let config_dir = temp_dir.join(".config").join("skm");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("config.yaml"),
            "default_registry: default\nregistries:\n  default: git@github.com:skills-yaml/registry.git\n",
        )
        .unwrap();

        // 2. Test use_version
        use_version("test-skill", "v1.1.0", &config_path, false, true, false).unwrap();

        let updated_config = SkillsConfig::load_from_file(&config_path).unwrap();
        assert_eq!(updated_config.skills[0].version.as_deref(), Some("v1.1.0"));

        // Check symlinks
        let symlink_path = temp_dir.join(".claude").join("skills").join("test-skill");
        assert!(symlink_path.is_symlink());

        // 3. Test update_to_latest
        update_to_latest("test-skill", &config_path, false, false, true, false).unwrap();
        let latest_config = SkillsConfig::load_from_file(&config_path).unwrap();
        assert_eq!(latest_config.skills[0].version.as_deref(), Some("v1.1.0"));

        // A stale cache must not downgrade a newer configured pin.
        let mut newer_config = latest_config;
        newer_config.skills[0].version = Some("v1.2.0".to_string());
        newer_config.save_to_file(&config_path).unwrap();
        update_to_latest("test-skill", &config_path, false, false, true, false).unwrap();
        assert_eq!(
            SkillsConfig::load_from_file(&config_path).unwrap().skills[0]
                .version
                .as_deref(),
            Some("v1.2.0")
        );

        // Restore env vars
        if let Some(home) = original_home {
            std::env::set_var("HOME", home);
        } else {
            std::env::remove_var("HOME");
        }
        std::env::set_current_dir(original_dir).unwrap();
        fs::remove_dir_all(&temp_dir).unwrap();
    }
}
