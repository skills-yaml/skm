#![cfg(unix)]

use serde_yaml::Value;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use walkdir::WalkDir;

const LOCK: &str = "skills.lock.yaml";
const JOURNAL: &str = "skills.lock.yaml.recovery";
const BASE: &str = "name: example
agents: [claude, codex, cursor]
skills: [{name: workspace/sample, path: ./skill}]
publisher_metadata: {policy: retained}
";
const PLUGIN: &str = "
- name: toolkit
  version: 1.2.3
  source:
    marketplace: skills-yaml/registry
    path: plugins/workspace/toolkit/v1.2.3
    ref: plugin/workspace/toolkit/v1.2.3
  agents: [cursor, claude, codex]
";

struct Fixture {
    root: tempfile::TempDir,
    project: PathBuf,
    home: PathBuf,
    user: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let home = root.path().join("home");
        let user = home.join(".skm");
        for scope in [&project, &user] {
            fs::create_dir_all(scope.join("skill")).unwrap();
            fs::write(scope.join("skills.yaml"), BASE).unwrap();
            fs::write(
                scope.join("skill/SKILL.md"),
                "---\nname: sample\ndescription: A sample skill.\n---\n\n# Sample\n",
            )
            .unwrap();
        }
        let bin = root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        for name in ["claude", "codex", "cursor-agent", "git"] {
            let path = bin.join(name);
            fs::write(&path, "#!/bin/sh\n: > \"$SKM_PLUGIN_SENTINEL\"\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self {
            root,
            project,
            home,
            user,
        }
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let sentinel = self.root.path().join("invoked");
        let output = Command::new(env!("CARGO_BIN_EXE_skm"))
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join("xdg-config"))
            .env("XDG_CACHE_HOME", self.home.join("xdg-cache"))
            .env("PATH", self.root.path().join("bin"))
            .env("SKM_PLUGIN_SENTINEL", &sentinel)
            .env("SKM_NO_UPDATE_CHECK", "1")
            .stdin(Stdio::null())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?}\n{}\n{}",
            stdout(&output),
            stderr(&output)
        );
        assert!(!sentinel.exists());
        output
    }

    fn snapshot(&self) -> Vec<(PathBuf, Entry)> {
        snapshot(self.root.path())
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
            let value = if kind.is_symlink() {
                Entry::Link(fs::read_link(&path).unwrap())
            } else if kind.is_dir() {
                Entry::Directory
            } else {
                Entry::File(fs::read(&path).unwrap())
            };
            (path, value)
        })
        .collect()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn declare(root: &Path, plugins: &str) {
    fs::write(root.join("skills.yaml"), format!("{BASE}plugins:{plugins}")).unwrap();
}

fn write_lock(root: &Path, lock: &Value) {
    fs::write(root.join(LOCK), serde_yaml::to_string(lock).unwrap()).unwrap();
}

fn journal(root: &Path, scope: &str) {
    let manifest = fs::read(root.join("skills.yaml")).unwrap();
    let previous = fs::read(root.join(LOCK)).ok();
    let mut journal: Value = serde_yaml::from_str(
        "scope: project\nmanifest: []\nprevious_lock: null\nlinks: {}\nnative: {plan: {links: {}, native: [], desired_lock: null}}\n",
    ).unwrap();
    journal["scope"] = scope.into();
    journal["manifest"] = serde_yaml::to_value(manifest).unwrap();
    journal["previous_lock"] = serde_yaml::to_value(&previous).unwrap();
    journal["native"]["plan"]["desired_lock"] = serde_yaml::to_value(previous).unwrap();
    fs::write(root.join(JOURNAL), serde_yaml::to_string(&journal).unwrap()).unwrap();
}

fn release(version: &str) -> Value {
    let mut release: Value = serde_yaml::from_str(PLUGIN).unwrap();
    let mut release = release.as_sequence_mut().unwrap().remove(0);
    release.as_mapping_mut().unwrap().remove("agents");
    release["namespace"] = "workspace".into();
    release["id"] = "toolkit".into();
    release["version"] = version.into();
    release["source"]["path"] = format!("plugins/workspace/toolkit/v{version}").into();
    release["source"]["ref"] = format!("plugin/workspace/toolkit/v{version}").into();
    release["resolved_sha"] = "0123456789abcdef0123456789abcdef01234567".into();
    release["provided_skills"] = serde_yaml::from_str("[workspace/sample]").unwrap();
    release
}

fn state(scope: &str, verified_version: Option<&str>, status: &str) -> Value {
    let mut state: Value = serde_yaml::from_str(
        "requested_scope: project\nactual_scope: null\nnative_id: null\nownership: null\nverified: null\nstatus: failed\nreason: Previous request failed.\n",
    ).unwrap();
    state["requested_scope"] = scope.into();
    state["status"] = status.into();
    if let Some(version) = verified_version {
        let mut verified = release(version);
        for (key, value) in [
            ("actual_scope", scope),
            ("ownership", "skm-owned"),
            ("native_id", "toolkit@registry"),
        ] {
            verified[key] = value.into();
            state[key] = value.into();
        }
        state["verified"] = verified;
    }
    state
}

fn seed_lock(root: &Path, scope: &str, version: &str, agents: &[(&str, Value)]) -> Value {
    let mut lock: Value = if scope == "project" {
        serde_yaml::from_str(
            "schema_version: 2\nkind: skills\nproject: example\nagents: [claude, codex, cursor]\nskills: []\noutputs: []\nmetadata: {policy: retained}\n",
        ).unwrap()
    } else {
        serde_yaml::from_str("schema_version: 2\nkind: skills\n").unwrap()
    };
    let mut record = release(version);
    record["agents"] = Value::Mapping(
        agents
            .iter()
            .map(|(agent, state)| ((*agent).into(), state.clone()))
            .collect(),
    );
    lock["plugins"] = Value::Sequence(vec![record]);
    write_lock(root, &lock);
    lock
}

#[test]
fn install_reports_mixed_incomplete_targets() {
    let fixture = Fixture::new();
    fixture.run(&["install", "--global", "--yes"], 0);
    declare(&fixture.user, PLUGIN);
    let link = fixture.home.join(".agents/skills/sample");
    assert_eq!(fs::read_link(&link).unwrap(), fixture.user.join("skill"));
    let before = fixture.snapshot();
    let result = fixture.run(&["install", "--global", "--yes"], 1);
    let text = stdout(&result);
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 3);
    for (line, expected) in lines.iter().zip([
        "[cursor, user] manual-action-required.",
        "[claude, user] failed.",
        "[codex, user] failed.",
    ]) {
        assert!(
            line.starts_with(&format!("workspace/toolkit@1.2.3 {expected}")),
            "{line}"
        );
    }
    assert!(text.contains("Cursor's in-app plugin interface"));
    assert!(stderr(&result).contains("Plugin installation incomplete"));
    assert!(!stderr(&result).contains("Successfully installed"));
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn install_preview_preserves_both_scopes() {
    let fixture = Fixture::new();
    declare(&fixture.project, PLUGIN);
    declare(&fixture.user, PLUGIN);
    journal(&fixture.project, "project");
    journal(&fixture.user, "user");
    let before = fixture.snapshot();
    for (scope, global, statuses) in [
        (
            "project",
            &[][..],
            ["requires-global", "failed", "requires-global"],
        ),
        (
            "user",
            &["--global"][..],
            ["manual-action-required", "failed", "failed"],
        ),
    ] {
        let text = fixture.run(&[&["install", "--dry-run"], global].concat(), 1);
        assert!(stdout(&text).contains("Pending plugin recovery journal"));
        assert_eq!(fixture.snapshot(), before);
        let output = fixture.run(&[&["install", "--json"], global].concat(), 1);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["pending_recovery"], true);
        let targets = report["plugins"].as_array().unwrap();
        assert_eq!(targets.len(), 3);
        for ((target, agent), status) in targets
            .iter()
            .zip(["cursor", "claude", "codex"])
            .zip(statuses)
        {
            assert_eq!(target["plugin"], "workspace/toolkit");
            assert_eq!(target["version"], "1.2.3");
            assert_eq!(target["agent"], agent);
            assert_eq!(target["requested_scope"], scope);
            assert_eq!(target.get("actual_scope"), Some(&serde_json::Value::Null));
            assert_eq!(target["status"], status);
            assert!(!target["reason"].as_str().unwrap().is_empty());
            assert!(target.get("ownership").is_none());
            assert!(target.get("retained_version").is_none());
        }
        assert_eq!(fixture.snapshot(), before);
    }
}

#[test]
fn check_reports_missing_and_unverifiable_delivery() {
    let fixture = Fixture::new();
    declare(&fixture.project, PLUGIN);
    seed_lock(
        &fixture.project,
        "project",
        "1.2.3",
        &[
            ("claude", state("project", Some("1.2.3"), "installed")),
            ("codex", state("project", None, "requires-global")),
        ],
    );
    let before = fixture.snapshot();
    let output = stderr(&fixture.run(&["check"], 1));
    for expected in [
        "[cursor, project] requires-global. No matching plugin lock record.",
        "[claude, project] failed. Native installation for this agent and scope is awaiting qualification.",
        "[codex, project] requires-global. Previous request failed.",
        "Missing symlink",
        "Plugin verification incomplete",
    ] {
        assert!(output.contains(expected), "{output}");
    }
    assert!(!output.contains("[SUCCESS]"));
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn list_reports_retained_version_and_pending_recovery() {
    let fixture = Fixture::new();
    declare(&fixture.project, &PLUGIN.replace("1.2.3", "2.0.0"));
    seed_lock(
        &fixture.project,
        "project",
        "2.0.0",
        &[("claude", state("project", Some("1.2.3"), "failed"))],
    );
    journal(&fixture.project, "project");
    let before = fixture.snapshot();
    let output = stdout(&fixture.run(&["list"], 0));
    assert!(output.contains("workspace/toolkit@2.0.0 [claude, project] failed (actual: project, ownership: skm-owned, retained: 1.2.3)"));
    assert!(output.contains("Previous request failed."));
    assert!(output.contains("Pending plugin recovery journal."));
    assert!(!output.contains(".claude/skills"));
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn check_reports_pending_recovery_without_replaying() {
    let fixture = Fixture::new();
    journal(&fixture.project, "project");
    journal(&fixture.user, "user");
    let before = fixture.snapshot();
    let output = stderr(&fixture.run(&["check"], 1));
    assert!(output.contains("[FAIL] Pending plugin recovery journal."));
    assert!(output.contains("Plugin verification incomplete"));
    let listed = stdout(&fixture.run(&["list"], 0));
    assert!(listed.contains("Pending plugin recovery journal."));
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn install_reconciles_deleted_last_declaration() {
    let fixture = Fixture::new();
    for (root, scope, global) in [
        (&fixture.project, "project", &[][..]),
        (&fixture.user, "user", &["--global"][..]),
    ] {
        seed_lock(
            root,
            scope,
            "1.2.3",
            &[("claude", state(scope, None, "failed"))],
        );
        journal(root, scope);
        let args = [&["install", "--yes"][..], global].concat();
        fixture.run(&args, 0);
        assert!(!root.join(JOURNAL).exists());
        if scope == "project" {
            let lock: Value = serde_yaml::from_slice(&fs::read(root.join(LOCK)).unwrap()).unwrap();
            assert_eq!(lock["schema_version"], 1);
            assert_eq!(lock["metadata"]["policy"], "retained");
            assert!(lock.get("plugins").is_none());
        } else {
            assert!(!root.join(LOCK).exists());
        }
        let before = fixture.snapshot();
        fixture.run(&args, 0);
        assert_eq!(fixture.snapshot(), before);
    }
}

#[test]
fn remove_plugin_updates_only_selected_declaration() {
    let fixture = Fixture::new();
    let other = PLUGIN.replace("toolkit", "other");
    declare(&fixture.project, &format!("{PLUGIN}{other}"));
    let manifest = fixture.project.join("skills.yaml");
    fs::set_permissions(&manifest, fs::Permissions::from_mode(0o640)).unwrap();
    let mut lock = seed_lock(
        &fixture.project,
        "project",
        "1.2.3",
        &[("claude", state("project", None, "failed"))],
    );
    let mut unrelated = lock["plugins"][0].clone();
    unrelated["id"] = "other".into();
    unrelated["name"] = "other".into();
    unrelated["source"]["path"] = "plugins/workspace/other/v1.2.3".into();
    unrelated["source"]["ref"] = "plugin/workspace/other/v1.2.3".into();
    lock["plugins"]
        .as_sequence_mut()
        .unwrap()
        .push(unrelated.clone());
    write_lock(&fixture.project, &lock);
    let before = fixture.snapshot();
    let preview = fixture.run(&["remove", "--plugin", "workspace/toolkit", "--dry-run"], 0);
    assert!(stdout(&preview).contains("[claude, project] would remove."));
    assert!(!stdout(&preview).contains("workspace/other"));
    assert_eq!(fixture.snapshot(), before);
    assert!(
        stderr(&fixture.run(&["remove", "--plugin", "workspace/toolkit"], 0)).contains("cancelled")
    );
    assert_eq!(fixture.snapshot(), before);
    assert!(
        stderr(&fixture.run(&["remove", "--plugin", "workspace/toolkit", "--force"], 2))
            .contains("--force")
    );
    let applied = stdout(&fixture.run(&["remove", "--plugin", "workspace/toolkit", "--yes"], 0));
    assert!(applied.contains("[claude, project] removed. Plugin reference removed"));
    assert!(!applied.contains("workspace/other"));
    let doc: Value = serde_yaml::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let expected: Value = serde_yaml::from_str(&format!("{BASE}plugins:{other}")).unwrap();
    assert_eq!(doc, expected);
    assert_eq!(
        fs::metadata(manifest).unwrap().permissions().mode() & 0o777,
        0o640
    );
    let lock: Value =
        serde_yaml::from_slice(&fs::read(fixture.project.join(LOCK)).unwrap()).unwrap();
    assert_eq!(lock["plugins"], Value::Sequence(vec![unrelated]));
}

#[test]
fn remove_unverifiable_owned_plugin_retains_evidence() {
    let fixture = Fixture::new();
    fixture.run(&["install", "--yes"], 0);
    let ordinary: Value =
        serde_yaml::from_slice(&fs::read(fixture.project.join(LOCK)).unwrap()).unwrap();
    declare(&fixture.project, PLUGIN);
    let owned = state("project", Some("1.2.3"), "installed");
    let mut lock = seed_lock(
        &fixture.project,
        "project",
        "1.2.3",
        &[("claude", owned.clone())],
    );
    lock["skills"] = ordinary["skills"].clone();
    lock["outputs"] = ordinary["outputs"].clone();
    write_lock(&fixture.project, &lock);
    let manifest = fs::read(fixture.project.join("skills.yaml")).unwrap();
    let link = fixture.project.join(".claude/skills/sample");
    let target = fs::read_link(&link).unwrap();
    let output = fixture.run(&["remove", "--plugin", "workspace/toolkit", "--yes"], 1);
    assert!(stdout(&output).contains("[claude, project] failed."));
    assert!(stderr(&output).contains("Plugin removal incomplete"));
    let after: Value =
        serde_yaml::from_slice(&fs::read(fixture.project.join(LOCK)).unwrap()).unwrap();
    assert_eq!(
        after["plugins"][0]["agents"]["claude"]["verified"],
        owned["verified"]
    );
    assert_eq!(after["metadata"], lock["metadata"]);
    assert_eq!(
        fs::read(fixture.project.join("skills.yaml")).unwrap(),
        manifest
    );
    assert_eq!(fs::read_link(link).unwrap(), target);
}

#[test]
fn global_plugin_commands_ignore_current_project() {
    let fixture = Fixture::new();
    fixture.run(&["install", "--yes"], 0);
    fs::write(fixture.project.join("skills.yaml"), "name: [malformed").unwrap();
    fs::write(fixture.project.join(LOCK), "schema_version: 99").unwrap();
    fs::write(fixture.project.join(JOURNAL), "scope: [malformed").unwrap();
    declare(&fixture.user, PLUGIN);
    seed_lock(
        &fixture.user,
        "user",
        "1.2.3",
        &[("claude", state("user", None, "failed"))],
    );
    let before = snapshot(&fixture.project);
    for (args, code) in [
        (&["install", "--global", "--yes"][..], 1),
        (&["check", "--global"][..], 1),
        (&["list", "--global"][..], 0),
        (
            &[
                "remove",
                "--plugin",
                "workspace/toolkit",
                "--global",
                "--yes",
            ][..],
            0,
        ),
    ] {
        let output = fixture.run(args, code);
        assert!(format!("{}{}", stdout(&output), stderr(&output)).contains("[claude, user]"));
        assert_eq!(snapshot(&fixture.project), before);
    }
    let manifest: Value =
        serde_yaml::from_slice(&fs::read(fixture.user.join("skills.yaml")).unwrap()).unwrap();
    assert!(manifest.get("plugins").is_none());
    assert!(!fixture.user.join(LOCK).exists());
}

#[test]
fn clean_preserves_unmanaged_plugin_collisions() {
    let fixture = Fixture::new();
    declare(&fixture.project, PLUGIN);
    seed_lock(
        &fixture.project,
        "project",
        "1.2.3",
        &[
            ("claude", state("project", Some("1.2.3"), "installed")),
            ("codex", state("project", Some("1.2.3"), "installed")),
        ],
    );
    let broken = fixture.project.join(".claude/skills/sample");
    let directory = fixture.project.join(".agents/skills/sample");
    fs::create_dir_all(broken.parent().unwrap()).unwrap();
    symlink(fixture.project.join("missing"), &broken).unwrap();
    fs::create_dir_all(&directory).unwrap();
    let unrelated = broken.with_file_name("unrelated");
    symlink(fixture.project.join("also-missing"), &unrelated).unwrap();
    let saved_lock = fs::read(fixture.project.join(LOCK)).unwrap();
    let saved_manifest = fs::read(fixture.project.join("skills.yaml")).unwrap();
    for args in [
        &["clean", "symlinks", "--broken", "--yes"][..],
        &["clean", "reset", "--symlinks", "--yes"][..],
    ] {
        let output = stderr(&fixture.run(args, 0));
        for path in [&broken, &directory] {
            assert!(
                output.contains(&format!(
                    "Unmanaged plugin collision at '{}'",
                    path.display()
                )),
                "{output}"
            );
        }
        assert_eq!(
            fs::read_link(&broken).unwrap(),
            fixture.project.join("missing")
        );
        assert!(directory.is_dir());
        assert!(!unrelated.is_symlink());
        assert_eq!(fs::read(fixture.project.join(LOCK)).unwrap(), saved_lock);
        assert_eq!(
            fs::read(fixture.project.join("skills.yaml")).unwrap(),
            saved_manifest
        );
    }

    let fixture = Fixture::new();
    declare(&fixture.project, PLUGIN);
    seed_lock(
        &fixture.project,
        "project",
        "1.2.3",
        &[("claude", state("project", None, "failed"))],
    );
    let link = fixture.project.join(".claude/skills/sample");
    let target = fixture.project.join("skill");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink(&target, &link).unwrap();
    let output = stderr(&fixture.run(&["clean", "symlinks", "--broken", "--yes"], 0));
    assert!(!output.contains("Unmanaged plugin collision"), "{output}");
    assert_eq!(fs::read_link(link).unwrap(), target);
}

#[test]
fn toolkit_refuses_plugin_evidence_without_writes() {
    let fixture = Fixture::new();
    for plugins in [format!("plugins:{PLUGIN}"), String::new()] {
        fs::write(
            fixture.project.join("skills.yaml"),
            format!("{BASE}toolkit: {{manifest: toolkit.yaml, version: 1.2.3}}\n{plugins}"),
        )
        .unwrap();
        if plugins.is_empty() {
            seed_lock(
                &fixture.project,
                "project",
                "1.2.3",
                &[("claude", state("project", None, "failed"))],
            );
        }
        let before = fixture.snapshot();
        for args in [&["install", "--yes"][..], &["check"][..]] {
            let output = fixture.run(args, 1);
            assert!(
                stderr(&output).contains("Plugin delivery requires a skills-only manifest"),
                "{output:?}"
            );
            assert_eq!(fixture.snapshot(), before);
        }
    }
}
