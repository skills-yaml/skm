#![cfg(unix)]

use serde_yaml::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const LOCK: &str = "skills.lock.yaml";
const JOURNAL: &str = "skills.lock.yaml.recovery";
const SCOPE_LOCK: &str = "skills.lock.yaml.lock";
const LINK: &str = ".agents/skills/compatibility";
const MANIFEST: &str = include_str!("fixtures/plugin_compatibility/skills.yaml");
const LEGACY_LOCK: &str = include_str!("fixtures/plugin_compatibility/skills.lock.yaml");
const SKILL: &[u8] = include_bytes!("fixtures/plugin_compatibility/skill/SKILL.md");
const PLUGINS: &str = "\
- namespace: workspace
  id: workspace-toolkit
  name: workspace-toolkit
  version: 0.20.0
  source:
    marketplace: skills-yaml/registry
    path: plugins/workspace/workspace-toolkit/v0.20.0
    ref: plugin/workspace/workspace-toolkit/v0.20.0
  resolved_sha: 0123456789abcdef0123456789abcdef01234567
  provided_skills: [workspace/write-spec]
  agents:
    codex:
      requested_scope: project
      actual_scope: null
      native_id: null
      ownership: null
      verified: null
      status: requires-global
      reason: Requires installation at user scope.
";

struct Fixture {
    _root: tempfile::TempDir,
    project: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let home = root.path().join("home");
        for scope in [&project, &home.join(".skm")] {
            fs::create_dir_all(scope.join("skill")).unwrap();
            fs::write(scope.join("skills.yaml"), MANIFEST).unwrap();
            fs::write(scope.join("skill/SKILL.md"), SKILL).unwrap();
        }
        let fixture = Self {
            _root: root,
            project,
            home,
        };
        fixture.success(&["install", "--yes"]);
        fixture
    }

    fn scope(&self) -> PathBuf {
        self.home.join(".skm")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_skm"))
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join("xdg"))
            .env("SKM_NO_UPDATE_CHECK", "1")
            .args(args)
            .output()
            .unwrap()
    }

    fn success(&self, args: &[&str]) {
        let result = self.run(args);
        assert!(result.status.success(), "{args:?}: {result:?}");
    }

    fn refuses(&self, args: &[&str], reason: &str) {
        let result = self.run(args);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{args:?}: {result:?}");
        assert!(stderr.contains(reason), "{args:?}: {stderr}");
    }

    fn assert_project_unchanged(&self, lock: &str) {
        assert_eq!(fs::read_to_string(self.project.join(LOCK)).unwrap(), lock);
        assert_eq!(
            fs::read_to_string(self.project.join("skills.yaml")).unwrap(),
            MANIFEST
        );
        assert_eq!(
            fs::read_link(self.project.join(LINK)).unwrap(),
            self.project.join("skill")
        );
    }
}

fn project_lock() -> Value {
    let mut lock: Value = serde_yaml::from_str(LEGACY_LOCK).unwrap();
    lock["schema_version"] = 2.into();
    lock["plugins"] = serde_yaml::from_str(PLUGINS).unwrap();
    lock
}

fn installed_lock() -> Value {
    let mut lock = project_lock();
    let mut verified = lock["plugins"][0].clone();
    verified.as_mapping_mut().unwrap().remove("agents");
    for (field, value) in [
        ("actual_scope", "project"),
        ("native_id", "workspace-toolkit@registry"),
        ("ownership", "skm-owned"),
    ] {
        verified[field] = value.into();
        lock["plugins"][0]["agents"]["codex"][field] = value.into();
    }
    let state = &mut lock["plugins"][0]["agents"]["codex"];
    state["verified"] = verified;
    state["status"] = "installed".into();
    state["reason"] = "".into();
    lock
}

fn write_yaml(root: &Path, lock: &Value) -> String {
    let bytes = serde_yaml::to_string(lock).unwrap();
    fs::write(root.join(LOCK), &bytes).unwrap();
    bytes
}

#[test]
fn valid_schema_two_passes_lock_preflight() {
    let fixture = Fixture::new();
    let lock = write_yaml(&fixture.project, &project_lock());
    fixture.success(&["list"]);
    fixture.success(&["install", "--json"]);
    fixture.refuses(&["check"], "Plugin verification incomplete");
    fixture.assert_project_unchanged(&lock);
    assert!(!fixture.project.join(SCOPE_LOCK).exists());
    assert!(!fixture.project.join(JOURNAL).exists());
}

#[test]
fn ordinary_reinstall_preserves_plugins_and_metadata() {
    let fixture = Fixture::new();
    let mut before = installed_lock();
    before["project"] = "stale project".into();
    before["publisher_metadata"] = serde_yaml::from_str("policy: [retained]").unwrap();
    let stale = write_yaml(&fixture.project, &before);

    let guard = fs::File::create(fixture.project.join(SCOPE_LOCK)).unwrap();
    guard.try_lock().unwrap();
    fixture.refuses(&["install", "--yes"], "Another plugin writer");
    fixture.assert_project_unchanged(&stale);
    drop(guard);
    fixture.refuses(&["install", "--yes"], "Plugin installation incomplete");
    let lock = fs::read_to_string(fixture.project.join(LOCK)).unwrap();
    let after: Value = serde_yaml::from_str(&lock).unwrap();
    let state = &after["plugins"][0]["agents"]["codex"];
    assert_eq!(
        state["verified"],
        before["plugins"][0]["agents"]["codex"]["verified"]
    );
    assert_eq!(state["status"], "requires-global");
    assert_eq!(after["publisher_metadata"], before["publisher_metadata"]);
    assert_eq!(after["schema_version"], 2);
    assert_eq!(after["project"], "Plugin compatibility");
    fixture.refuses(&["install", "--yes"], "Plugin installation incomplete");
    fixture.assert_project_unchanged(&lock);
}

#[test]
fn rejects_damaged_ownership_before_mutation() {
    let fixture = Fixture::new();
    for (value, reason) in [
        (
            Value::Null,
            "Contradictory verified plugin ownership evidence",
        ),
        ("unknown".into(), "Invalid plugin lock records"),
        (
            "external".into(),
            "Contradictory verified plugin ownership evidence",
        ),
    ] {
        let mut lock = installed_lock();
        lock["plugins"][0]["agents"]["codex"]["ownership"] = value;
        let lock = write_yaml(&fixture.project, &lock);
        fixture.refuses(&["install", "--yes"], reason);
        fixture.assert_project_unchanged(&lock);
    }
}

#[test]
fn rejects_invalid_schema_two_envelopes() {
    let fixture = Fixture::new();
    for (key, value, reason) in [
        ("plugins", None, "requires a nonempty plugins list"),
        (
            "plugins",
            Some(Value::Null),
            "requires a nonempty plugins list",
        ),
        (
            "plugins",
            Some(Value::Sequence(vec![])),
            "requires a nonempty plugins list",
        ),
        (
            "plugins",
            Some(Value::Sequence(vec![Value::Null])),
            "Invalid plugin lock records",
        ),
        (
            "kind",
            Some(Value::Null),
            "unsupported skills.lock.yaml kind",
        ),
        ("kind", None, "requires kind: skills"),
        ("toolkit", Some(Value::Null), "Conflicting toolkit data"),
        (
            "outputs",
            Some(Value::Null),
            "Invalid schema-2 project lock fields",
        ),
    ] {
        let mut lock = project_lock();
        if let Some(value) = value {
            lock[key] = value;
        } else {
            lock.as_mapping_mut().unwrap().remove(key);
        }
        let lock = write_yaml(&fixture.project, &lock);
        fixture.refuses(&["install", "--yes"], reason);
        fixture.assert_project_unchanged(&lock);
    }
}

#[test]
fn rewritten_lock_requires_trusted_restoration() {
    let fixture = Fixture::new();
    let trusted = serde_yaml::to_string(&installed_lock()).unwrap();
    let rewritten = trusted.replacen("schema_version: 2", "schema_version: 1", 1);
    fs::write(fixture.project.join(LOCK), &rewritten).unwrap();
    fixture.refuses(
        &["install", "--yes"],
        "Restore a trusted plugin-aware lock backup",
    );
    fixture.assert_project_unchanged(&rewritten);

    fs::write(fixture.project.join(LOCK), &trusted).unwrap();
    fixture.success(&["list"]);
    fixture.refuses(&["check"], "Plugin verification incomplete");
    fixture.assert_project_unchanged(&trusted);
}

#[test]
fn global_plugin_lock_is_scope_isolated() {
    let fixture = Fixture::new();
    let project = "schema_version: 9\nkind: skills\n";
    fs::write(fixture.project.join(LOCK), project).unwrap();
    let global = fixture.scope();
    let mut lock: Value = serde_yaml::from_str("schema_version: 2\nkind: skills\n").unwrap();
    lock["plugins"] = serde_yaml::from_str(&PLUGINS.replace("requires-global", "failed")).unwrap();
    let wrong_scope = write_yaml(&global, &lock);
    fixture.refuses(
        &["check", "--global"],
        "requested scope does not match User scope",
    );
    assert_eq!(fs::read_to_string(global.join(LOCK)).unwrap(), wrong_scope);

    lock["plugins"][0]["agents"]["codex"]["requested_scope"] = "user".into();
    write_yaml(&global, &lock);
    fixture.success(&["install", "--global", "--yes"]);
    fixture.success(&["list", "--global"]);
    fixture.success(&["remove", "compatibility", "--global", "--yes"]);
    assert!(!fixture.home.join(LINK).exists());
    assert!(!global.join(LOCK).exists());
    fixture.assert_project_unchanged(project);
}

#[test]
fn pending_recovery_blocks_mutation() {
    let fixture = Fixture::new();
    let path = fixture.project.join(JOURNAL);
    for (snapshot, reason) in [
        (
            "scope: project\nmanifest: []\nprevious_lock: null\nlinks: {}\nnative: {}\n",
            "Pending plugin recovery journal",
        ),
        ("scope: [\n", "Invalid plugin recovery journal"),
    ] {
        fs::write(&path, snapshot).unwrap();
        for args in [
            &["config", "set", "name", "edited"][..],
            &["clean", "reset", "--symlinks", "--yes"],
        ] {
            fixture.refuses(args, reason);
        }
        if reason == "Pending plugin recovery journal" {
            let preview = fixture.run(&["install", "--json"]);
            assert!(!preview.status.success());
            let report: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
            assert_eq!(report["pending_recovery"], true);
            fixture.refuses(&["check"], reason);
            assert!(!fixture.project.join(SCOPE_LOCK).exists());
            fixture.refuses(&["install", "--yes"], reason);
            fs::remove_file(fixture.project.join(SCOPE_LOCK)).unwrap();
        } else {
            for args in [
                &["install", "--yes"][..],
                &["install", "--json"],
                &["check"],
            ] {
                fixture.refuses(args, reason);
            }
        }
        fixture.assert_project_unchanged(LEGACY_LOCK);
        assert_eq!(fs::read_to_string(&path).unwrap(), snapshot);
        assert!(!fixture.project.join(SCOPE_LOCK).exists());
    }
    fixture.success(&["install", "--global", "--yes"]);
    assert!(!fixture.scope().join(LOCK).exists());
    assert!(!fixture.scope().join(SCOPE_LOCK).exists());
    assert!(!fixture.scope().join(JOURNAL).exists());
}
