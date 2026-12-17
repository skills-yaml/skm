#![cfg(unix)]

use serde_json::Value;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use walkdir::WalkDir;

const MANIFEST: &str = "name: fixture
agents: [goose, cursor, gemini-cli, claude, codex, antigravity, copilot]
skills: [{name: workspace/sample, source: default}]
plugins:
  - name: toolkit
    version: 1.2.3
    source:
      marketplace: skills-yaml/registry
      path: plugins/workspace/toolkit/v1.2.3
      ref: plugin/workspace/toolkit/v1.2.3
";
const LOCK: &str = "schema_version: 1\nkind: skills\nproject: fixture\n";
const SCHEMA_TWO: &str = "schema_version: 2\nkind: skills\nplugins: []\n";
const AGENTS: &[&str] = &[
    "cursor",
    "gemini-cli",
    "claude",
    "codex",
    "antigravity",
    "copilot",
];

struct Fixture {
    root: tempfile::TempDir,
    home: PathBuf,
    project: PathBuf,
    bin: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let project = root.path().join("project");
        let bin = root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        for name in [
            "claude",
            "codex",
            "copilot",
            "agy",
            "gemini",
            "cursor-agent",
            "git",
            "agent",
        ] {
            let path = bin.join(name);
            fs::write(&path, "#!/bin/sh\n: > \"$SKM_PLUGIN_SENTINEL\"\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cache = home.join(".skm/cache/registries");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("retained"), "cached registry").unwrap();
        for scope in [&home, &project] {
            let link = scope.join(".agents/skills/sample");
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            let skill = scope.join("existing");
            fs::create_dir(&skill).unwrap();
            fs::write(skill.join("SKILL.md"), "existing skill").unwrap();
            symlink(skill, link).unwrap();
        }
        fs::write(project.join("skills.lock.yaml"), LOCK).unwrap();
        Self {
            root,
            home,
            project,
            bin,
        }
    }

    fn manifest(&self, global: bool) -> PathBuf {
        if global {
            self.home.join(".skm/skills.yaml")
        } else {
            self.project.join("skills.yaml")
        }
    }

    fn incomplete_install(&self, global: bool, mode: &str) -> Output {
        let before = snapshot(self.root.path());
        let mut command = Command::new(env!("CARGO_BIN_EXE_skm"));
        command
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join("xdg-config"))
            .env("XDG_CACHE_HOME", self.home.join("xdg-cache"))
            .env("SKM_NO_UPDATE_CHECK", "1")
            .env("PATH", &self.bin)
            .env("SKM_PLUGIN_SENTINEL", self.root.path().join("invoked"))
            .args(["install", mode]);
        if global {
            command.arg("--global");
        }
        let output = command.output().unwrap();
        assert!(!output.status.success(), "{global} {mode}: {output:?}");
        assert!(!self.root.path().join("invoked").exists());
        assert_eq!(snapshot(self.root.path()), before);
        output
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Directory,
    File(Vec<u8>),
    Link(PathBuf),
}

fn snapshot(root: &Path) -> Vec<(PathBuf, Entry)> {
    WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .map(|entry| {
            let entry = entry.unwrap();
            let path = entry.into_path();
            let kind = fs::symlink_metadata(&path).unwrap().file_type();
            let state = if kind.is_symlink() {
                Entry::Link(fs::read_link(&path).unwrap())
            } else if kind.is_dir() {
                Entry::Directory
            } else {
                Entry::File(fs::read(&path).unwrap())
            };
            (path, state)
        })
        .collect()
}

#[test]
fn reports_each_supported_agent_in_both_scopes_without_mutating_or_executing() {
    let fixture = Fixture::new();
    for (global, scope, statuses) in [
        (
            false,
            "project",
            [
                "requires-global",
                "requires-global",
                "failed",
                "requires-global",
                "requires-global",
                "requires-global",
            ],
        ),
        (
            true,
            "user",
            [
                "manual-action-required",
                "failed",
                "failed",
                "failed",
                "failed",
                "failed",
            ],
        ),
    ] {
        fs::write(fixture.manifest(global), MANIFEST).unwrap();
        fs::write(fixture.manifest(!global), "name: [malformed").unwrap();
        if global {
            fs::write(fixture.project.join("skills.lock.yaml"), SCHEMA_TWO).unwrap();
        }
        let output = fixture.incomplete_install(global, "--json");
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["pending_recovery"], false);
        let plugins = json["plugins"].as_array().unwrap();
        assert_eq!(plugins.len(), AGENTS.len());
        for ((target, agent), status) in plugins.iter().zip(AGENTS).zip(statuses) {
            assert_eq!(target["plugin"], "workspace/toolkit");
            assert_eq!(target["version"], "1.2.3");
            assert_eq!(target["agent"], *agent);
            assert_eq!(target["requested_scope"], scope);
            assert_eq!(target.get("actual_scope"), Some(&Value::Null));
            assert_eq!(target["status"], status);
            assert!(!target["reason"].as_str().unwrap().is_empty());
        }
        for mode in ["--dry-run", "--yes"] {
            let output = fixture.incomplete_install(global, mode);
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert_eq!(stdout.lines().count(), AGENTS.len());
            for ((line, agent), status) in stdout.lines().zip(AGENTS).zip(statuses) {
                assert!(
                    line.starts_with(&format!(
                        "workspace/toolkit@1.2.3 [{agent}, {scope}] {status}."
                    )),
                    "{line}"
                );
            }
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.contains("Plugin installation incomplete"));
            assert!(!stderr.contains("Successfully installed"));
            if global {
                assert!(stdout.contains("Cursor's in-app plugin interface"));
            } else {
                assert!(stdout.contains("~/.skm/skills.yaml"));
                assert!(stdout.contains("skm install --global"));
            }
        }
    }
}

#[test]
fn reports_manifest_order_and_explicit_targets() {
    let fixture = Fixture::new();
    let defaults = MANIFEST.replace(
        "[goose, cursor, gemini-cli, claude, codex, antigravity, copilot]",
        "[goose, codex]",
    );
    let manifest = defaults.replace("    version: 1.2.3", "    agents: [claude, cursor]\n    version: 1.2.3")
        + "  - name: other\n    version: 2.0.0\n    source: {marketplace: skills-yaml/registry, path: plugins/team/other/v2.0.0, ref: plugin/team/other/v2.0.0}\n";
    fs::write(fixture.manifest(false), manifest).unwrap();
    let output = fixture.incomplete_install(false, "--json");
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let targets: Vec<_> = json["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|target| {
            (
                target["plugin"].as_str().unwrap(),
                target["agent"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        targets,
        [
            ("workspace/toolkit", "claude"),
            ("workspace/toolkit", "cursor"),
            ("team/other", "codex")
        ]
    );
}

#[test]
fn no_plugin_targets_still_prevent_delivery_and_user_bootstrap() {
    let fixture = Fixture::new();
    fs::remove_dir_all(fixture.home.join(".skm")).unwrap();
    let manifest = MANIFEST.replace(
        "[goose, cursor, gemini-cli, claude, codex, antigravity, copilot]",
        "[goose]",
    );
    fs::write(fixture.manifest(false), manifest).unwrap();
    let output = fixture.incomplete_install(false, "--yes");
    assert!(String::from_utf8_lossy(&output.stderr).contains("at least one plugin-capable agent"));
    assert!(!fixture.home.join(".skm").exists());
}

#[test]
fn validates_the_selected_lock_before_reporting_scope_results() {
    let fixture = Fixture::new();
    for global in [false, true] {
        let manifest = fixture.manifest(global);
        fs::write(&manifest, MANIFEST).unwrap();
        fs::write(manifest.with_file_name("skills.lock.yaml"), SCHEMA_TWO).unwrap();
        for mode in ["--yes", "--dry-run", "--json"] {
            let output = fixture.incomplete_install(global, mode);
            assert!(output.stdout.is_empty());
            assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported lockfile schema"));
        }
    }
}

#[test]
fn missing_project_manifest_bootstraps_only_during_an_actual_install() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let project = root.path().join("project");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&project).unwrap();
    let user_state = home.join(".skm");
    let install = |mode: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_skm"))
            .current_dir(&project)
            .env_clear()
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("xdg-config"))
            .env("XDG_CACHE_HOME", home.join("xdg-cache"))
            .env("SKM_NO_UPDATE_CHECK", "1")
            .args(["install", mode])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{mode}: {output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).trim_end(),
            "Error: skills.yaml file not found. Run 'skm init' to create one."
        );
        assert_eq!(fs::read_dir(&project).unwrap().count(), 0);
    };

    for mode in ["--dry-run", "--json"] {
        install(mode);
        assert!(!user_state.exists());
    }

    install("--yes");
    assert!(user_state.join("config.yaml").is_file());
    assert!(user_state.join("cache/registries").is_dir());
    assert_eq!(
        fs::read(user_state.join("skills.yaml")).unwrap(),
        b"name: Global skills\nagents: []\nskills: []\n"
    );
    assert!(!user_state.join("skills.lock.yaml").exists());
    assert!(!home.join(".agents").exists());
    let before = snapshot(&home);
    install("--yes");
    assert_eq!(snapshot(&home), before);
}
