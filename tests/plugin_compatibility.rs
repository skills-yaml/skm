#![cfg(unix)]

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

const MANIFEST: &str = include_str!("fixtures/plugin_compatibility/skills.yaml");
const LEGACY_LOCK: &[u8] = include_bytes!("fixtures/plugin_compatibility/skills.lock.yaml");
const SKILL: &[u8] = include_bytes!("fixtures/plugin_compatibility/skill/SKILL.md");
const LINK: &str = ".agents/skills/compatibility";

fn write_skill(root: &Path) {
    fs::create_dir_all(root.join("skill")).unwrap();
    fs::write(root.join("skill/SKILL.md"), SKILL).unwrap();
}

fn skm(home: &Path, project: &Path, args: &[&str]) {
    let output = Command::new(env!("CARGO_BIN_EXE_skm"))
        .current_dir(project)
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("SKM_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "skm {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn project_link_only_install_preserves_the_legacy_lock_bytes() {
    for suffix in ["", "plugins: []\n"] {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let project = root.path().join("project");
        fs::create_dir(&home).unwrap();
        write_skill(&project);
        let manifest = format!("{MANIFEST}{suffix}");
        let manifest_path = project.join("skills.yaml");
        let lock = project.join("skills.lock.yaml");
        let link = project.join(LINK);
        fs::write(&manifest_path, &manifest).unwrap();

        skm(&home, &project, &["install", "--yes"]);
        assert_eq!(fs::read(&lock).unwrap(), LEGACY_LOCK);
        assert_eq!(fs::read_to_string(&manifest_path).unwrap(), manifest);
        let target = fs::read_link(&link).unwrap();
        assert_eq!(
            fs::canonicalize(&link).unwrap(),
            fs::canonicalize(project.join("skill")).unwrap()
        );

        for args in [&["check"][..], &["install", "--yes"]] {
            skm(&home, &project, args);
            assert_eq!(fs::read(&lock).unwrap(), LEGACY_LOCK);
            assert_eq!(fs::read_to_string(&manifest_path).unwrap(), manifest);
            assert_eq!(fs::read_link(&link).unwrap(), target);
        }
    }
}

#[test]
fn global_link_only_install_leaves_the_project_untouched_and_has_no_user_lock() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let global = home.join(".skm");
    let project = root.path().join("project");
    write_skill(&global);
    write_skill(&project);
    fs::write(project.join("skills.yaml"), MANIFEST).unwrap();
    fs::write(project.join("skills.lock.yaml"), LEGACY_LOCK).unwrap();
    let project_link = project.join(LINK);
    // The stale link makes any accidental project check fail.
    let project_target = project.join("unrelated");
    fs::create_dir(&project_target).unwrap();
    fs::create_dir_all(project_link.parent().unwrap()).unwrap();
    symlink(&project_target, &project_link).unwrap();

    for suffix in ["", "plugins: []\n"] {
        let manifest = format!("{MANIFEST}{suffix}");
        fs::write(global.join("skills.yaml"), &manifest).unwrap();
        for args in [
            &["install", "--global", "--yes"][..],
            &["check", "--global"],
        ] {
            skm(&home, &project, args);
            assert_eq!(
                fs::symlink_metadata(global.join("skills.lock.yaml"))
                    .unwrap_err()
                    .kind(),
                ErrorKind::NotFound
            );
            assert_eq!(
                fs::canonicalize(home.join(LINK)).unwrap(),
                fs::canonicalize(global.join("skill")).unwrap()
            );
            assert_eq!(
                fs::read_to_string(global.join("skills.yaml")).unwrap(),
                manifest
            );
            assert_eq!(
                fs::read_to_string(project.join("skills.yaml")).unwrap(),
                MANIFEST
            );
            assert_eq!(
                fs::read(project.join("skills.lock.yaml")).unwrap(),
                LEGACY_LOCK
            );
            assert_eq!(fs::read_link(&project_link).unwrap(), project_target);
        }
    }
}
