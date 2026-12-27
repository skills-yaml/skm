#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture {
    root: tempfile::TempDir,
    project: PathBuf,
    home: PathBuf,
    config_home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let home = root.path().join("home");
        let config_home = root.path().join("config");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(config_home.join("skm")).unwrap();
        Self {
            root,
            project,
            home,
            config_home,
        }
    }

    fn skm(&self, args: &[&str]) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_skm"))
            .args(args)
            .current_dir(&self.project)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.config_home)
            .env("XDG_CACHE_HOME", self.root.path().join("xdg-cache"))
            .env("SKM_NO_UPDATE_CHECK", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "skm {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn base_config(&self, default: &str, registry: &Path) {
        fs::write(
            self.config_home.join("skm/config.yaml"),
            format!(
                "default_registry: {default}\nregistries:\n  {default}: {}\ncheck_for_updates: false\n",
                registry.display()
            ),
        )
        .unwrap();
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn registry_with_skill(root: &Path, name: &str) {
    let version = root.join(format!("skills/acme/{name}/v1.0.0"));
    fs::create_dir_all(&version).unwrap();
    fs::write(
        version.join("SKILL.md"),
        format!("---\nname: {name}\nmetadata:\n  skm-version: \"1.0.0\"\n---\n# {name}\n"),
    )
    .unwrap();
    symlink("v1.0.0", version.parent().unwrap().join("latest")).unwrap();
    git(root, &["init", "--quiet"]);
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "fixture",
        ],
    );
}

#[test]
fn ordinary_install_previews_links_and_lock_then_repeats_without_changes() {
    let fixture = Fixture::new();
    let source = fixture.project.join("alpha");
    fs::create_dir(&source).unwrap();
    fs::write(
        source.join("SKILL.md"),
        "---\nname: alpha\ndescription: Fixture skill.\n---\n# Alpha\n",
    )
    .unwrap();
    fs::write(
        fixture.project.join("skills.yaml"),
        "name: fixture\nagents: [codex, cursor]\nskills:\n  - name: alpha\n    path: alpha\n",
    )
    .unwrap();
    let preview = fixture.skm(&["install", "--dry-run", "--json"]);
    let plan: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(plan["actions"].as_array().unwrap().len(), 3);
    assert!(!fixture.project.join("skills.lock.yaml").exists());
    assert!(!fixture.project.join(".agents/skills/alpha").exists());
    assert!(!fixture.config_home.join("skm/config.yaml").exists());
    fixture.skm(&["install", "--yes"]);
    fixture.skm(&["check"]);
    let lock = fs::read(fixture.project.join("skills.lock.yaml")).unwrap();
    let repeat = fixture.skm(&["install", "--dry-run", "--json"]);
    let repeat_plan: serde_json::Value = serde_json::from_slice(&repeat.stdout).unwrap();
    assert!(repeat_plan["actions"].as_array().unwrap().is_empty());
    fixture.skm(&["install", "--yes"]);
    assert_eq!(
        fs::read(fixture.project.join("skills.lock.yaml")).unwrap(),
        lock
    );

    let beta = fixture.project.join("beta");
    fs::create_dir(&beta).unwrap();
    fs::write(
        beta.join("SKILL.md"),
        "---\nname: beta\ndescription: Fixture skill.\n---\n# Beta\n",
    )
    .unwrap();
    fixture.skm(&["add", "beta", "--path", "beta", "--yes"]);
    fixture.skm(&["install", "--yes"]);
    fixture.skm(&["check"]);
    let expanded = fs::read(fixture.project.join("skills.lock.yaml")).unwrap();
    assert_ne!(expanded, lock);
    fixture.skm(&["remove", "beta", "--yes"]);
    fixture.skm(&["check"]);
    assert_eq!(
        fs::read(fixture.project.join("skills.lock.yaml")).unwrap(),
        lock
    );
    fs::write(
        fixture.home.join(".skm/skills.yaml"),
        format!(
            "name: Global\nagents: [codex]\nskills:\n  - name: alpha\n    path: {}\n",
            source.display()
        ),
    )
    .unwrap();
    fixture.skm(&["install", "--global", "--yes"]);
    assert!(fixture.home.join(".agents/skills/alpha").is_symlink());
    assert_eq!(
        fs::read(fixture.project.join("skills.lock.yaml")).unwrap(),
        lock
    );
}

#[test]
fn project_registry_override_and_selected_default_drive_new_additions() {
    let fixture = Fixture::new();
    let global_repo = fixture.root.path().join("global-repo");
    let project_repo = fixture.root.path().join("project-repo");
    fs::create_dir(&global_repo).unwrap();
    fs::create_dir(&project_repo).unwrap();
    registry_with_skill(&global_repo, "wrong");
    registry_with_skill(&project_repo, "right");
    fixture.base_config("custom", &global_repo);
    fs::write(
        fixture.project.join("skills.yaml"),
        format!(
            "name: fixture\nregistries:\n  custom: {}\nagents: [codex]\nskills: []\n",
            project_repo.display()
        ),
    )
    .unwrap();
    fixture.skm(&["registry", "set-default", "custom"]);
    fixture.skm(&["cache", "refresh", "custom"]);
    let cache = fixture.home.join(".skm/cache/registries/custom");
    assert_eq!(
        git(&cache, &["remote", "get-url", "origin"]),
        project_repo.display().to_string()
    );
    let versions = fixture.skm(&["skill", "versions", "acme/right", "--json"]);
    let version_output: serde_json::Value = serde_json::from_slice(&versions.stdout).unwrap();
    assert_eq!(version_output["registry"], "custom");
    fixture.skm(&["add", "acme/right", "--kind", "skill", "--yes"]);
    let manifest = fs::read_to_string(fixture.project.join("skills.yaml")).unwrap();
    assert!(manifest.contains("source: custom"));
    fixture.skm(&["install", "--yes"]);
    assert!(fixture.project.join(".agents/skills/right").is_symlink());
}

#[test]
fn bulk_upgrade_previews_and_updates_all_exact_pins() {
    let fixture = Fixture::new();
    let cache = fixture.home.join(".cache/skm/registries/default");
    fixture.base_config("default", &cache);
    for name in ["alpha", "beta"] {
        for version in ["1.0.0", "1.1.0"] {
            let path = cache.join(format!("skills/acme/{name}/v{version}"));
            fs::create_dir_all(&path).unwrap();
            fs::write(
                path.join("SKILL.md"),
                format!(
                    "---\nname: {name}\nmetadata:\n  skm-version: \"{version}\"\n---\n# {name}\n"
                ),
            )
            .unwrap();
        }
    }
    let local = fixture.project.join("local");
    fs::create_dir(&local).unwrap();
    fs::write(
        local.join("SKILL.md"),
        "---\nname: local\ndescription: Fixture skill.\n---\n# Local\n",
    )
    .unwrap();
    let manifest_path = fixture.project.join("skills.yaml");
    fs::write(
        &manifest_path,
        "name: fixture\nagents: [codex]\nskills:\n  - name: acme/alpha\n    source: default\n    version: v1.0.0\n  - name: acme/beta\n    source: default\n    version: v1.0.0\n  - name: local\n    path: local\n",
    )
    .unwrap();
    let before = fs::read(&manifest_path).unwrap();
    fixture.skm(&["skill", "upgrade", "--all", "--dry-run"]);
    assert_eq!(fs::read(&manifest_path).unwrap(), before);
    assert!(!fixture.project.join("skills.lock.yaml").exists());
    fixture.skm(&["skill", "upgrade", "--all", "--yes"]);
    fixture.skm(&["check"]);
    let manifest = fs::read_to_string(&manifest_path).unwrap();
    assert_eq!(manifest.matches("version: v1.1.0").count(), 2);
    assert!(manifest.contains("path: local"));
    assert!(fixture.project.join(".agents/skills/alpha").is_symlink());
    assert!(fixture.project.join("skills.lock.yaml").exists());
}

#[test]
fn cache_transition_retains_legacy_sources_and_rejects_conflicts() {
    let fixture = Fixture::new();
    let origin = fixture.root.path().join("registry with spaces");
    fs::create_dir(&origin).unwrap();
    registry_with_skill(&origin, "alpha");
    let other = fixture.root.path().join("other");
    fs::create_dir(&other).unwrap();
    registry_with_skill(&other, "wrong");
    fixture.base_config("local", &origin);
    let manifest_path = fixture.project.join("skills.yaml");
    let manifest = format!("name: fixture\nregistries:\n  local: {}\nagents: [codex]\nskills:\n  - name: acme/alpha\n    source: local\n    version: v1.0.0\n", origin.display());
    fs::write(&manifest_path, &manifest).unwrap();
    let historical = fixture.home.join(".cache/skm/registries/local");
    let os_cache = fixture.root.path().join("xdg-cache/skm/registries/local");
    fs::create_dir_all(os_cache.parent().unwrap()).unwrap();
    git(
        fixture.root.path(),
        &[
            "clone",
            "--quiet",
            origin.to_str().unwrap(),
            os_cache.to_str().unwrap(),
        ],
    );
    // The distinct OS cache is used when the historical linker cache is absent.
    fixture.skm(&["install", "--yes"]);
    let link = fixture.project.join(".agents/skills/alpha");
    assert!(fs::read_link(&link).unwrap().starts_with(&os_cache));
    fixture.skm(&["check"]);
    let status = fixture.skm(&["cache", "status", "local"]);
    let status = String::from_utf8(status.stdout).unwrap();
    assert!(status.contains(&os_cache.display().to_string()));
    assert!(status.contains("Cached: Yes"));
    fs::create_dir_all(historical.parent().unwrap()).unwrap();
    git(
        fixture.root.path(),
        &[
            "clone",
            "--quiet",
            origin.to_str().unwrap(),
            historical.to_str().unwrap(),
        ],
    );
    // Historical linker root wins over the distinct OS root.
    let versions = fixture.skm(&[
        "skill",
        "versions",
        "acme/alpha",
        "--registry",
        "local",
        "--json",
    ]);
    assert!(serde_json::from_slice::<serde_json::Value>(&versions.stdout).is_ok());
    fixture.skm(&["install", "--yes"]);
    assert!(fs::read_link(&link).unwrap().starts_with(&historical));
    fixture.skm(&["cache", "refresh", "local"]);
    let canonical = fixture.home.join(".skm/cache/registries/local");
    assert!(canonical.is_dir() && historical.is_dir() && os_cache.is_dir());
    assert!(fs::read_link(&link).unwrap().starts_with(&historical));
    let check = Command::new(env!("CARGO_BIN_EXE_skm"))
        .args(["check"])
        .current_dir(&fixture.project)
        .env("HOME", &fixture.home)
        .env("XDG_CONFIG_HOME", &fixture.config_home)
        .env("XDG_CACHE_HOME", fixture.root.path().join("xdg-cache"))
        .env("SKM_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(!check.status.success());
    let error = String::from_utf8(check.stderr).unwrap();
    assert!(error.contains("wrong target"));
    assert!(error.contains("skm install"));
    fixture.skm(&["install", "--yes"]);
    fixture.skm(&["check"]);
    assert!(fs::read_link(&link).unwrap().starts_with(&canonical));
    let previous_link = fs::read_link(&link).unwrap();
    let changed = manifest.replace(&origin.display().to_string(), &other.display().to_string());
    fs::write(&manifest_path, &changed).unwrap();
    let before = fs::read(&manifest_path).unwrap();
    let dev_skill = fixture.project.join("dev-alpha");
    fs::create_dir(&dev_skill).unwrap();
    fs::write(dev_skill.join("SKILL.md"), "# Development skill\n").unwrap();
    for args in [
        &["install", "--yes"][..],
        &["skill", "versions", "acme/alpha", "--registry", "local"][..],
        &["search", "alpha", "--registry", "local"][..],
        &["cache", "refresh", "local"][..],
        &["cache", "status", "local"][..],
        &["skill", "outdated", "acme/alpha"][..],
        &["skill", "use", "acme/alpha@v1.0.0", "--yes"][..],
        &["skill", "upgrade", "acme/alpha", "--yes"][..],
        &[
            "dev",
            "link",
            "dev-alpha",
            "--name",
            "alpha",
            "--agent",
            "codex",
        ][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_skm"))
            .args(args)
            .current_dir(&fixture.project)
            .env("HOME", &fixture.home)
            .env("XDG_CONFIG_HOME", &fixture.config_home)
            .env("XDG_CACHE_HOME", fixture.root.path().join("xdg-cache"))
            .env("SKM_NO_UPDATE_CHECK", "1")
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("different or missing origin"),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("choose a distinct registry alias")
        );
        assert!(!String::from_utf8_lossy(&output.stderr).contains("cache clear"));
        assert_eq!(fs::read(&manifest_path).unwrap(), before);
        assert_eq!(fs::read_link(&link).unwrap(), previous_link);
    }
    assert!(historical.is_dir() && os_cache.is_dir());
    assert!(!fixture.project.join(".skm-dev.yaml").exists());
    fixture.skm(&["cache", "clear", "local", "--yes"]);
    assert!(!canonical.exists());
    assert!(historical.is_dir() && os_cache.is_dir());
    assert_eq!(fs::read(&manifest_path).unwrap(), before);
    assert_eq!(fs::read_link(&link).unwrap(), previous_link);
}

#[test]
fn cache_cleanup_never_prunes_a_local_registry_source() {
    let fixture = Fixture::new();
    let source = fixture.root.path().join("local-registry");
    let version = source.join("skills/acme/alpha/v1.0.0");
    fs::create_dir_all(&version).unwrap();
    fs::write(version.join("SKILL.md"), "# Alpha\n").unwrap();
    fixture.base_config("local", &source);
    fixture.skm(&["cache", "refresh", "local"]);
    let cache = fixture.home.join(".skm/cache/registries/local");
    assert!(cache.is_symlink());
    fixture.skm(&["cache", "prune", "local", "--keep", "0", "--yes"]);
    assert!(version.join("SKILL.md").exists());
    fixture.skm(&["cache", "clear", "local", "--yes"]);
    assert!(!cache.exists());
    assert!(version.join("SKILL.md").exists());
}

#[test]
fn relative_git_origin_remains_valid_after_source_disappears() {
    let fixture = Fixture::new();
    let source = fixture.root.path().join("registry with spaces");
    fs::create_dir(&source).unwrap();
    registry_with_skill(&source, "alpha");
    let location = "../registry with spaces";
    fs::write(fixture.project.join("skills.yaml"), format!("name: fixture\nregistries: {{local: '{location}'}}\nagents: [codex]\nskills:\n  - {{name: acme/alpha, source: local, version: v1.0.0}}\n")).unwrap();
    fixture.base_config("local", &source);
    let legacy = fixture.home.join(".cache/skm/registries/local");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    git(
        &fixture.project,
        &["clone", "--quiet", location, legacy.to_str().unwrap()],
    );
    fixture.skm(&["install", "--yes"]);
    fs::rename(&source, fixture.root.path().join("retired-source")).unwrap();
    fixture.skm(&["check"]);
    assert!(fs::read_link(fixture.project.join(".agents/skills/alpha"))
        .unwrap()
        .starts_with(&legacy));
}

#[test]
fn cache_clear_rejects_symlinked_parent_without_touching_external_files() {
    let fixture = Fixture::new();
    let external = fixture.root.path().join("external");
    fs::create_dir_all(external.join("local")).unwrap();
    fs::write(external.join("local/keep"), "keep").unwrap();
    fixture.base_config("local", &external);
    fs::create_dir_all(fixture.home.join(".skm/cache")).unwrap();
    symlink(&external, fixture.home.join(".skm/cache/registries")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_skm"))
        .args(["cache", "clear", "local", "--yes"])
        .current_dir(&fixture.project)
        .env("HOME", &fixture.home)
        .env("XDG_CONFIG_HOME", &fixture.config_home)
        .env("XDG_CACHE_HOME", fixture.root.path().join("xdg-cache"))
        .env("SKM_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(
        fs::read_to_string(external.join("local/keep")).unwrap(),
        "keep"
    );
}

#[test]
fn search_suggestions_disambiguate_colliding_bundle_and_remain_executable() {
    let fixture = Fixture::new();
    let registry = fixture.root.path().join("registry");
    fs::create_dir(&registry).unwrap();
    registry_with_skill(&registry, "alpha");
    fs::write(
        registry.join("skills/acme/manifest.yaml"),
        "schema_version: 2\nnamespace: acme\npackages: {alpha: 1.0.0}\nbundles: {alpha: {packages: [alpha]}, starter: {packages: [alpha]}}\n",
    )
    .unwrap();
    git(&registry, &["add", "."]);
    git(
        &registry,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "bundles",
        ],
    );
    fixture.base_config("local", &registry);
    let config = fixture.project.join("skills.yaml");
    fs::write(&config, "name: fixture\nagents: [codex]\nskills: []\n").unwrap();

    let output = fixture.skm(&[
        "search",
        "alpha",
        "--registry",
        "local",
        "--limit",
        "1",
        "--json",
    ]);
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["total"], 2);
    let bundle = &json["matches"][0];
    assert_eq!(bundle["kind"], "bundle");
    assert_eq!(
        bundle["add_command"],
        "skm add acme/alpha --registry local --kind bundle"
    );
    let apply = bundle["apply_command"].as_str().unwrap();
    assert_eq!(
        apply,
        "skm add acme/alpha --registry local --kind bundle --yes && skm install --yes"
    );
    for command in apply.split(" && ") {
        let args: Vec<_> = command.split_whitespace().skip(1).collect();
        fixture.skm(&args);
    }
    let saved: serde_yaml::Value = serde_yaml::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(saved["skills"][0]["kind"], "bundle");
    assert!(fixture.project.join(".agents/skills/alpha").is_symlink());

    let text = fixture.skm(&["search", "alpha", "--registry", "local"]);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("skm add acme/alpha --registry local --kind bundle"));
    assert!(text.contains("skm add acme/alpha --registry local --kind skill"));
    let output = fixture.skm(&["search", "alpha", "--registry", "local", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let skill = json["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "skill")
        .unwrap();
    let skill_command = skill["add_command"].as_str().unwrap();
    assert_eq!(
        skill_command,
        "skm add acme/alpha --registry local --kind skill"
    );
    fs::write(&config, "name: fixture\nagents: [codex]\nskills: []\n").unwrap();
    let mut args: Vec<_> = skill_command.split_whitespace().skip(1).collect();
    args.push("--yes");
    fixture.skm(&args);
    let saved: serde_yaml::Value = serde_yaml::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert!(saved["skills"][0].get("kind").is_none());
    let output = fixture.skm(&["search", "starter", "--registry", "local", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        json["matches"][0]["add_command"],
        "skm add acme/starter --registry local"
    );
    assert_eq!(
        json["matches"][0]["apply_command"],
        "skm add acme/starter --registry local --yes && skm install --yes"
    );
}
