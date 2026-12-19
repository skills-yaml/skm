#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MANIFEST: &str = "name: fixture\nagents: [codex]\nskills: [{name: sample, path: ./local}]\n";
const UNSUPPORTED_LOCK: &str = "schema_version: 9\nkind: skills\n";
const DAMAGED_PLUGIN_RECORDS: &str = "\
plugins:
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
      actual_scope: project
      native_id: workspace-toolkit@registry
      ownership: skm-owned
      status: installed
      reason: ''
";
const LOCK: &str = "skills.lock.yaml";
const LINK: &str = ".agents/skills/sample";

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
            fs::create_dir_all(scope.join("local")).unwrap();
            fs::write(scope.join("skills.yaml"), MANIFEST).unwrap();
            fs::write(
                scope.join("local/SKILL.md"),
                "---\nname: sample\ndescription: Fixture skill.\n---\n\n# Sample\n",
            )
            .unwrap();
        }
        let fixture = Self {
            _root: root,
            project,
            home,
        };
        fixture.success(&["install", "--yes"]);
        fixture.success(&["install", "--global", "--yes"]);
        fixture
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_skm"))
            .current_dir(&self.project)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join("xdg"))
            .env("SKM_NO_UPDATE_CHECK", "1")
            .args(args)
            .output()
            .unwrap()
    }

    fn success(&self, args: &[&str]) {
        let result = self.command(args);
        assert!(result.status.success(), "{args:?}: {result:?}");
    }

    fn refuses(&self, args: &[&str], reason: &str) {
        let result = self.command(args);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{args:?}");
        assert!(stderr.contains(reason), "{args:?}: {stderr}");
    }
}

fn assert_scope(scope: &Path, link: &Path, lock: &str) {
    assert_eq!(
        fs::read_to_string(scope.join("skills.yaml")).unwrap(),
        MANIFEST
    );
    assert_eq!(fs::read_to_string(scope.join(LOCK)).unwrap(), lock);
    assert_eq!(fs::read_link(link).unwrap(), scope.join("local"));
}

#[test]
fn rejects_unsupported_or_damaged_project_lock_before_delivery_and_maintenance() {
    let fixture = Fixture::new();
    let project = &fixture.project;
    let damaged = format!(
        "{}{DAMAGED_PLUGIN_RECORDS}",
        fs::read_to_string(project.join(LOCK)).unwrap().replacen(
            "schema_version: 1",
            "schema_version: 2",
            1
        ),
    );
    let global_manifest = fixture.home.join(".skm/skills.yaml");
    let settings = fixture.home.join(".skm/config.yaml");
    let previous_settings = fs::read(&settings).unwrap();
    for (lock, reason) in [
        (UNSUPPORTED_LOCK, "unsupported lockfile schema"),
        (
            damaged.as_str(),
            "Missing verified plugin ownership evidence",
        ),
    ] {
        fs::write(project.join(LOCK), lock).unwrap();
        for args in [
            &["install", "--yes"][..],
            &["install", "--json"],
            &["check"],
            &["list"],
            &["init", "--non-interactive", "--name", "edited"],
            &["add", "new", "--path", "local", "--yes"],
            &["remove", "sample", "--yes"],
            &["skill", "use", "sample@2.0.0", "--yes"],
            &["skill", "outdated", "--refresh"],
            &["skill", "upgrade", "sample", "--yes"],
            &["skill", "upgrade", "--all", "--yes"],
            &["config", "set", "name", "edited"],
            &["config", "unset", "name", "--yes"],
            &["config", "reset", "--yes"],
            &["clean", "symlinks", "--all", "--yes"],
            &["clean", "reset", "--symlinks", "--yes"],
            &["dev", "link", "local", "--force"],
            &["dev", "unlink", "sample", "--yes"],
        ] {
            fixture.refuses(args, reason);
            assert_scope(project, &project.join(LINK), lock);
            assert_eq!(fs::read_to_string(&global_manifest).unwrap(), MANIFEST);
            assert_eq!(fs::read(&settings).unwrap(), previous_settings);
            assert_eq!(
                fs::read_link(fixture.home.join(LINK)).unwrap(),
                fixture.home.join(".skm/local")
            );
            assert!(!fixture.home.join(".skm").join(LOCK).exists());
        }
    }
}

#[test]
fn protects_the_selected_scope_and_preflights_both_scopes_for_link_reset() {
    let fixture = Fixture::new();
    let project = &fixture.project;
    let global = fixture.home.join(".skm");
    let ordinary_lock = fs::read_to_string(project.join(LOCK)).unwrap();

    let damaged = format!("schema_version: 2\nkind: skills\n{DAMAGED_PLUGIN_RECORDS}")
        .replace("scope: project", "scope: user");
    for (lock, reason) in [
        (
            damaged.as_str(),
            "Missing verified plugin ownership evidence",
        ),
        (UNSUPPORTED_LOCK, "unsupported lockfile schema"),
    ] {
        fs::write(global.join(LOCK), lock).unwrap();
        for args in [
            &["install", "--global", "--yes"][..],
            &["check", "--global"],
            &["list", "--global"],
            &["remove", "sample", "--global", "--yes"],
            &["skill", "outdated", "--global", "--refresh"],
            &["clean", "reset", "--symlinks", "--yes"],
        ] {
            fixture.refuses(args, reason);
            assert_scope(&global, &fixture.home.join(LINK), lock);
            assert_scope(project, &project.join(LINK), &ordinary_lock);
        }
    }
    fixture.success(&["install", "--yes"]);
    fixture.success(&[
        "config",
        "set",
        "check_for_updates",
        "false",
        "--global",
        "--yes",
    ]);
    fixture.success(&["clean", "reset", "--cache", "--yes"]);
    assert_scope(&global, &fixture.home.join(LINK), UNSUPPORTED_LOCK);

    let global_manifest = global.join("skills.yaml");
    fs::remove_file(&global_manifest).unwrap();
    fixture.refuses(
        &["install", "--global", "--yes"],
        "unsupported lockfile schema",
    );
    assert!(!global_manifest.exists());
    assert_eq!(
        fs::read_to_string(global.join(LOCK)).unwrap(),
        UNSUPPORTED_LOCK
    );
    assert_scope(project, &project.join(LINK), &ordinary_lock);
    fs::write(global_manifest, MANIFEST).unwrap();

    fs::remove_file(global.join(LOCK)).unwrap();
    fs::write(project.join(LOCK), UNSUPPORTED_LOCK).unwrap();
    fixture.success(&["install", "--global", "--yes"]);
    fixture.success(&["check", "--global"]);
    fixture.success(&["list", "--global"]);
    fixture.success(&["remove", "sample", "--global", "--yes"]);
    assert!(!fixture.home.join(LINK).is_symlink());
    assert!(!global.join(LOCK).exists());
    assert_scope(project, &project.join(LINK), UNSUPPORTED_LOCK);
}

#[test]
fn validates_lock_envelopes_and_rejects_downgraded_plugin_metadata() {
    let fixture = Fixture::new();
    let project = &fixture.project;
    let lock = project.join(LOCK);
    let valid = fs::read_to_string(&lock).unwrap();

    for (contents, reason) in [
        (
            valid.replace("schema_version: 1\n", ""),
            "integer schema_version",
        ),
        (
            valid.replace("schema_version: 1", "schema_version: '1'"),
            "integer schema_version",
        ),
        (
            valid.replace("schema_version: 1", "schema_version: 1.0"),
            "integer schema_version",
        ),
        (
            valid.replace("schema_version: 1", "schema_version: 9"),
            "unsupported lockfile schema",
        ),
        (
            valid.replace("schema_version: 1", "schema_version: -1"),
            "integer schema_version",
        ),
        (
            valid.replace("kind: skills", "kind: other"),
            "unsupported skills.lock.yaml kind",
        ),
        (
            valid.replace("kind: skills\n", ""),
            "Invalid legacy toolkit lockfile",
        ),
        (
            format!("{valid}plugins: null\n"),
            "must not contain plugin state",
        ),
        (
            format!("{valid}plugins: []\n"),
            "must not contain plugin state",
        ),
        (
            format!("{valid}{DAMAGED_PLUGIN_RECORDS}"),
            "Restore a trusted plugin-aware lock backup",
        ),
    ] {
        fs::write(&lock, &contents).unwrap();
        fixture.refuses(&["install", "--yes"], reason);
        assert_scope(project, &project.join(LINK), &contents);
    }

    let opaque = format!("{valid}publisher_metadata:\n- retained\n");
    fs::write(&lock, &opaque).unwrap();
    fixture.success(&["install", "--yes"]);
    fixture.success(&["check"]);
    assert_scope(project, &project.join(LINK), &opaque);
}

#[test]
fn rejects_symlink_and_directory_lock_paths() {
    let fixture = Fixture::new();
    let lock = fixture.project.join(LOCK);
    let backing = fixture.project.join("other-lock.yaml");
    let original = fs::read(&lock).unwrap();
    fs::rename(&lock, &backing).unwrap();
    symlink(&backing, &lock).unwrap();
    fixture.refuses(
        &["config", "set", "name", "edited"],
        "Expected a regular file",
    );
    assert_eq!(fs::read_link(&lock).unwrap(), backing);
    assert_eq!(fs::read(&backing).unwrap(), original);
    fs::remove_file(&lock).unwrap();

    fs::create_dir(&lock).unwrap();
    fixture.refuses(&["install", "--yes"], "Expected a regular file");
    assert!(lock.is_dir());
    assert_eq!(
        fs::read_to_string(fixture.project.join("skills.yaml")).unwrap(),
        MANIFEST
    );
    assert_eq!(
        fs::read_link(fixture.project.join(LINK)).unwrap(),
        fixture.project.join("local")
    );
}

#[test]
fn bootstrap_and_settings_reset_cannot_recreate_a_missing_user_manifest_with_plugin_state() {
    for args in [
        &["install", "--yes"][..],
        &["config", "reset", "--global", "--yes"],
    ] {
        let fixture = Fixture::new();
        let global = fixture.home.join(".skm");
        let project_lock = fs::read_to_string(fixture.project.join(LOCK)).unwrap();
        let manifest = global.join("skills.yaml");
        let settings = global.join("config.yaml");
        let settings_before = "default_registry: local\nregistries: {local: ./registry}\n";
        fs::remove_file(&manifest).unwrap();
        fs::remove_dir_all(global.join("cache")).unwrap();
        fs::write(&settings, settings_before).unwrap();
        fs::write(global.join(LOCK), UNSUPPORTED_LOCK).unwrap();

        fixture.refuses(args, "unsupported lockfile schema");

        assert!(!manifest.exists(), "{args:?}");
        assert!(!global.join("cache").exists(), "{args:?}");
        assert_eq!(fs::read_to_string(settings).unwrap(), settings_before);
        assert_eq!(
            fs::read_to_string(global.join(LOCK)).unwrap(),
            UNSUPPORTED_LOCK
        );
        assert_eq!(
            fs::read_link(fixture.home.join(LINK)).unwrap(),
            global.join("local")
        );
        assert_scope(&fixture.project, &fixture.project.join(LINK), &project_lock);
    }
}

#[test]
fn outdated_bundle_refresh_refuses_protected_lock_before_creating_a_cache_entry() {
    let fixture = Fixture::new();
    let project = &fixture.project;
    fs::create_dir(project.join("registry")).unwrap();
    let manifest = "\
name: fixture
agents: [codex]
registries: {local: ./registry}
skills:
  - {name: sample/starter, kind: bundle, source: local}
";
    fs::write(project.join("skills.yaml"), manifest).unwrap();
    fs::write(project.join(LOCK), UNSUPPORTED_LOCK).unwrap();
    let cache = fixture.home.join(".skm/cache/registries/local");

    fixture.refuses(
        &["skill", "outdated", "--refresh"],
        "unsupported lockfile schema",
    );

    assert_eq!(
        fs::symlink_metadata(cache).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    assert_eq!(
        fs::read_to_string(project.join("skills.yaml")).unwrap(),
        manifest
    );
    assert_eq!(
        fs::read_to_string(project.join(LOCK)).unwrap(),
        UNSUPPORTED_LOCK
    );
    assert_eq!(
        fs::read_link(project.join(LINK)).unwrap(),
        project.join("local")
    );
}
