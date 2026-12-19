#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const INVALID_PLUGIN_MANIFEST: &str = "name: fixture
agents: [codex]
skills:
  - {name: sample, path: ./local-skill}
plugins:
  - name: toolkit
    version: 1.2.3
    source:
      marketplace: skills-yaml/registry
      path: plugins/workspace/toolkit/v1.2.3
      ref: main
";

fn valid_plugin_manifest() -> String {
    INVALID_PLUGIN_MANIFEST.replace("ref: main", "ref: plugin/workspace/toolkit/v1.2.3")
}

fn skm(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skm"))
        .current_dir(home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("SKM_NO_UPDATE_CHECK", "1")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn rejects_invalid_plugin_before_project_mutation() {
    let home = tempfile::tempdir().unwrap();
    let manifest = home.path().join("skills.yaml");
    fs::write(&manifest, INVALID_PLUGIN_MANIFEST).unwrap();
    for args in [
        &["install", "--yes"][..],
        &["config", "validate"],
        &["config", "set", "name", "edited"],
        &["remove", "sample", "--yes"],
        &["skill", "use", "sample@2.0.0", "--yes"],
        &["skill", "upgrade", "sample", "--yes"],
        &["skill", "upgrade", "--all", "--yes"],
    ] {
        let output = skm(home.path(), args);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            stdout.contains("source ref must match") || stderr.contains("source ref must match"),
            "{args:?}: {stdout} {stderr}"
        );
        assert_eq!(
            fs::read_to_string(&manifest).unwrap(),
            INVALID_PLUGIN_MANIFEST
        );
        assert!(!home.path().join("skills.lock.yaml").exists());
    }
}

#[test]
fn startup_validates_the_global_manifest_and_preserves_settings() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join(".skm");
    fs::create_dir(&state).unwrap();
    let manifest = state.join("skills.yaml");
    fs::write(&manifest, INVALID_PLUGIN_MANIFEST).unwrap();
    let settings = state.join("config.yaml");
    let settings_bytes =
        "default_registry: local\nregistries: {local: ./registry}\nplugins: opaque\n";
    fs::write(&settings, settings_bytes).unwrap();

    let result = skm(home.path(), &["config", "show", "--global"]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("source ref must match"));
    assert_eq!(
        fs::read_to_string(&manifest).unwrap(),
        INVALID_PLUGIN_MANIFEST
    );
    assert_eq!(fs::read_to_string(&settings).unwrap(), settings_bytes);
}

#[test]
fn global_base_settings_keep_opaque_plugin_metadata() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join(".skm");
    fs::create_dir(&state).unwrap();
    let settings = state.join("config.yaml");
    let bytes = "default_registry: local\nregistries: {local: ./registry}\nplugins: opaque\n";
    fs::write(&settings, bytes).unwrap();

    let result = skm(home.path(), &["config", "validate", "--global"]);
    assert!(
        result.status.success(),
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_to_string(settings).unwrap(), bytes);
}

#[test]
fn bootstrap_rejects_unknown_manifest_agent_before_writing_user_state() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join(".skm");
    fs::create_dir(&state).unwrap();
    let manifest = state.join("skills.yaml");
    let invalid = valid_plugin_manifest().replace("agents: [codex]", "agents: [codex, typo]");
    fs::write(&manifest, &invalid).unwrap();

    let args = ["config", "show", "--global"];
    let result = skm(home.path(), &args);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Unsupported agent 'typo'"));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), invalid);
    assert!(!state.join("config.yaml").exists());
    assert!(!state.join("cache").exists());

    let valid = invalid.replace("codex, typo", "codex, grok");
    fs::write(&manifest, &valid).unwrap();
    let result = skm(home.path(), &args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_to_string(manifest).unwrap(), valid);
    assert!(state.join("config.yaml").is_file());
    assert!(state.join("cache").is_dir());
}

#[test]
fn config_set_and_startup_reject_unknown_plugin_fields() {
    let project = tempfile::tempdir().unwrap();
    let project_manifest = project.path().join("skills.yaml");
    let global_home = tempfile::tempdir().unwrap();
    let state = global_home.path().join(".skm");
    fs::create_dir(&state).unwrap();
    let global_manifest = state.join("skills.yaml");
    let valid = format!("{}publisher_policy: [keep]\n", valid_plugin_manifest());
    for (field, invalid) in [
        (
            "agent",
            valid.replace("    source:", "    agent: [claude]\n    source:"),
        ),
        (
            "agents",
            valid.replace("    source:", "    source:\n      agents: [claude]"),
        ),
    ] {
        for (root, manifest, args) in [
            (
                project.path(),
                &project_manifest,
                &["config", "set", "name", "edited"][..],
            ),
            (
                global_home.path(),
                &global_manifest,
                &["config", "show", "--global"][..],
            ),
        ] {
            fs::write(manifest, &invalid).unwrap();
            let result = skm(root, args);
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert!(!result.status.success(), "{args:?} accepted {field}");
            assert!(
                stderr.contains(&format!("unknown field `{field}`")),
                "{args:?}: {stderr}"
            );
            assert_eq!(fs::read_to_string(manifest).unwrap(), invalid);
        }
        assert!(!state.join("config.yaml").exists());
        assert!(!state.join("cache").exists());
    }

    fs::write(&global_manifest, &valid).unwrap();
    let result = skm(global_home.path(), &["config", "show", "--global"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_to_string(global_manifest).unwrap(), valid);
}
