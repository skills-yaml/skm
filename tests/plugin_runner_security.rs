#[path = "../src/plugin/runner.rs"]
mod runner;

#[cfg(target_os = "linux")]
use runner::build_child_path;
use runner::{validate_identifier, FakeRunner, Invocation, NativeRunner, SystemRunner};
use std::io::ErrorKind;
use std::path::Path;

#[test]
fn rejects_unknown_binary_and_relative_approval() {
    let project = tempfile::tempdir().unwrap();
    for (binary, approved) in [("grok", None), ("claude", Some(Path::new("./claude")))] {
        let error = SystemRunner::resolve(binary, project.path(), approved, None)
            .err()
            .expect("invalid resolution request was accepted");
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_platform_fails_closed() {
    let project = tempfile::tempdir().unwrap();
    let error = SystemRunner::resolve("claude", project.path(), None, None)
        .err()
        .expect("unqualified platform was accepted");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

#[test]
fn rejects_consent_flags_without_recording_a_call() {
    let mut runner = FakeRunner::default();
    for flag in [
        "--consent",
        "--consent=true",
        "-y",
        "-y=true",
        "-ytrue",
        "-qy",
        "--yes",
        "--yes=true",
        "--accept-command",
        "--accept-command=anything",
    ] {
        let error = runner
            .run(&["plugin", "install", flag], Invocation::Captured)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{flag}");
    }
    assert!(runner.calls.is_empty());
}

#[test]
fn rejects_option_like_and_invalid_identifiers() {
    for invalid in ["", "-y", "--scope", "--help", "plugin\0name"] {
        assert_eq!(
            validate_identifier(invalid).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    validate_identifier("plugin@marketplace").unwrap();
}

#[test]
fn rejects_interactive_without_terminal() {
    let mut runner = FakeRunner::default();
    assert!(!runner.is_terminal());
    let error = runner
        .run(&["plugin", "install"], Invocation::Interactive)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("manual-action-required"));
    assert!(runner.calls.is_empty());
}

#[test]
fn preserves_interactive_refusal_and_exact_arguments() {
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    #[cfg(unix)]
    let declined = ExitStatus::from_raw(1 << 8);
    #[cfg(windows)]
    let declined = ExitStatus::from_raw(1);
    let mut runner = FakeRunner {
        terminal: true,
        responses: [Ok(Output {
            status: declined,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })]
        .into(),
        ..FakeRunner::default()
    };
    let args = [
        "plugin",
        "install",
        "plugin@marketplace",
        "--scope",
        "project",
    ];
    assert!(runner.is_terminal());
    let output = runner.run(&args, Invocation::Interactive).unwrap();
    assert_eq!(output.status, declined);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        runner.calls,
        [(args.map(str::to_owned).to_vec(), Invocation::Interactive)]
    );
    assert!(runner.responses.is_empty());
}

#[test]
fn fake_runner_fails_an_unexpected_call() {
    let mut runner = FakeRunner::default();
    let error = runner
        .run(&["--version"], Invocation::Captured)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Other);
    assert_eq!(
        runner.calls,
        [(vec!["--version".to_owned()], Invocation::Captured)]
    );
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::fs::{self, File, Permissions};
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use std::process::{Command, Output};
    use tempfile::{tempdir, tempdir_in, TempDir};

    const SENTINEL: &str = "#!/bin/sh\n: > \"$0.ran\"\nprintf '%s\\n' \"$@\"\n# A\n";

    fn write_sentinel(path: &Path) -> [u8; 32] {
        fs::write(path, SENTINEL).unwrap();
        set_mode(path, 0o700);
        Sha256::digest(SENTINEL).into()
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }

    fn assert_not_run(path: &Path) {
        assert!(
            !path.with_extension("ran").exists(),
            "sentinel ran: {}",
            path.display()
        );
    }

    fn probe(
        project: &Path,
        path: Option<&Path>,
        sha256: Option<[u8; 32]>,
    ) -> std::io::Result<Output> {
        SystemRunner::resolve("claude", project, path, sha256)?
            .run(&["--version"], Invocation::Captured)
    }

    fn trusted_fixture() -> TempDir {
        let fixture = (|| {
            let home = dirs::home_dir()?.canonicalize().ok()?;
            let status = fs::read_to_string("/proc/self/status").ok()?;
            let uid = status
                .lines()
                .find_map(|line| line.strip_prefix("Uid:"))?
                .split_whitespace()
                .nth(1)?
                .parse::<u32>()
                .ok()?;
            let protected = home.ancestors().all(|dir| {
                dir.metadata().is_ok_and(|metadata| {
                    metadata.is_dir()
                        && metadata.mode() & 0o022 == 0
                        && (metadata.uid() == 0 || metadata.uid() == uid)
                })
            });
            protected.then(|| tempdir_in(home).ok()).flatten()
        })();
        fixture.expect(
            "runner security coverage gap: no writable home with trusted ancestors for the executable fixture",
        )
    }

    #[test]
    fn ignores_path_shadow_binary() {
        const PROJECT: &str = "SKM_RUNNER_TEST_PROBE_PROJECT";
        if let Some(project) = std::env::var_os(PROJECT) {
            let shadow = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .next()
                .unwrap()
                .join("claude");
            let digest = Sha256::digest(SENTINEL).into();
            let error = probe(Path::new(&project), None, Some(digest)).unwrap_err();
            assert!(matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::PermissionDenied
            ));
            assert_not_run(&shadow);
            return;
        }
        let project = tempdir().unwrap();
        let shadow = tempdir().unwrap();
        let executable = shadow.path().join("claude");
        write_sentinel(&executable);
        // Isolate the PATH override from the other tests.
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "linux::ignores_path_shadow_binary"])
            .env(PROJECT, project.path())
            .env("PATH", shadow.path())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        assert_not_run(&executable);
    }

    #[test]
    fn pins_child_path_against_project_shadow() {
        const EXECUTABLE: &str = "SKM_RUNNER_TEST_CHILD_PATH_EXECUTABLE";
        const SCRIPT: &str = "#!/bin/sh\nprintf '%s\\n' \"$PATH\"\n";
        if let Some(executable) = std::env::var_os(EXECUTABLE) {
            let project = std::env::current_dir().unwrap();
            let digest = Sha256::digest(SCRIPT).into();
            let output = probe(&project, Some(Path::new(&executable)), Some(digest)).unwrap();
            assert!(output.status.success());
            let expected = build_child_path(
                &[Path::new("/usr/bin"), Path::new("/bin")],
                &[Path::new("/usr/local/bin")],
                &project,
            )
            .unwrap();
            assert_eq!(output.stdout, format!("{expected}\n").as_bytes());
            assert!(
                expected == "/usr/bin:/bin" || expected == "/usr/bin:/bin:/usr/local/bin",
                "unexpected pinned child PATH: {expected}"
            );
            return;
        }

        let project = tempdir().unwrap();
        let shadow = project.path().join("node_modules/.bin");
        fs::create_dir_all(&shadow).unwrap();
        let shadow_node = shadow.join("node");
        write_sentinel(&shadow_node);

        let fixture = trusted_fixture();
        let executable = fixture.path().join("claude");
        fs::write(&executable, SCRIPT).unwrap();
        set_mode(&executable, 0o700);

        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "linux::pins_child_path_against_project_shadow"])
            .current_dir(project.path())
            .env(EXECUTABLE, &executable)
            .env("PATH", &shadow)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        assert_not_run(&shadow_node);
    }

    #[test]
    fn child_path_omits_untrusted_optional_dirs_and_rejects_untrusted_required_dirs() {
        let fixture = trusted_fixture();
        let project = tempdir().unwrap();
        let writable = fixture.path().join("writable");
        fs::create_dir(&writable).unwrap();
        set_mode(&writable, 0o770);

        let path = build_child_path(
            &[Path::new("/usr/bin")],
            &[Path::new("/bin"), writable.as_path()],
            project.path(),
        )
        .unwrap();
        assert_eq!(path, "/usr/bin:/bin");

        let error = build_child_path(&[writable.as_path()], &[], project.path()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    }

    #[test]
    fn rejects_project_binary_and_symlink_into_project() {
        let project = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let executable = project.path().join("claude");
        let alias = outside.path().join("claude");
        let digest = write_sentinel(&executable);
        symlink(&executable, &alias).unwrap();
        for path in [&executable, &alias] {
            let error = probe(project.path(), Some(path), Some(digest)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("enters the project"));
            assert_not_run(path);
        }
        assert_not_run(&executable);
    }

    #[test]
    fn rejects_unsafe_executable_type_and_permissions() {
        let fixture = trusted_fixture();
        let project = tempdir().unwrap();
        let executable = fixture.path().join("claude");
        let digest = write_sentinel(&executable);
        for mode in [0o777, 0o644] {
            set_mode(&executable, mode);
            let error = probe(project.path(), Some(&executable), Some(digest)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied, "mode {mode:o}");
            assert_not_run(&executable);
        }
        fs::remove_file(&executable).unwrap();
        fs::create_dir(&executable).unwrap();
        let error = probe(project.path(), Some(&executable), Some(digest)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert_not_run(&executable);
    }

    #[test]
    fn rejects_writable_ancestors_even_through_symlink_chains() {
        let fixture = trusted_fixture();
        let project = tempdir().unwrap();
        let executable = fixture.path().join("claude");
        let digest = write_sentinel(&executable);
        let writable = fixture.path().join("writable");
        fs::create_dir(&writable).unwrap();
        set_mode(&writable, 0o770);
        let inside = writable.join("claude");
        write_sentinel(&inside);
        let link = writable.join("link");
        symlink("../claude", &link).unwrap();
        let alias = fixture.path().join("alias");
        symlink("writable/link", &alias).unwrap();
        for path in [&inside, &alias] {
            let error = probe(project.path(), Some(path), Some(digest)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("group- or world-writable"));
            assert_not_run(path);
        }
        assert_not_run(&executable);
    }

    #[test]
    fn rejects_missing_or_wrong_digest_before_version_probe() {
        let fixture = trusted_fixture();
        let project = tempdir().unwrap();
        let executable = fixture.path().join("claude");
        let digest = write_sentinel(&executable);
        let mut wrong = digest;
        wrong[0] ^= 1;
        for (approval, reason) in [
            (None, "requires an approved"),
            (Some(wrong), "does not match"),
        ] {
            let error = probe(project.path(), Some(&executable), approval).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert!(error.to_string().contains(reason));
            assert_not_run(&executable);
        }
    }

    fn resolve_fixture(fixture: &TempDir, project: &TempDir) -> (SystemRunner, PathBuf) {
        let executable = fixture.path().join("claude");
        let digest = write_sentinel(&executable);
        let runner =
            SystemRunner::resolve("claude", project.path(), Some(&executable), Some(digest))
                .unwrap();
        (runner, executable)
    }

    #[test]
    fn rejects_replaced_executable_even_with_identical_digest() {
        let fixture = trusted_fixture();
        let project = tempdir().unwrap();
        let (mut runner, executable) = resolve_fixture(&fixture, &project);
        let replacement = fixture.path().join("replacement");
        write_sentinel(&replacement);
        File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_modified(executable.metadata().unwrap().modified().unwrap())
            .unwrap();
        fs::rename(replacement, &executable).unwrap();
        let error = runner
            .run(&["--version"], Invocation::Captured)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("changed since approval"));
        assert_not_run(&executable);
    }

    #[test]
    fn rejects_modified_executable_even_with_unchanged_size_and_mtime() {
        let fixture = trusted_fixture();
        let project = tempdir().unwrap();
        let (mut runner, executable) = resolve_fixture(&fixture, &project);
        let original = executable.metadata().unwrap();
        fs::write(&executable, SENTINEL.replace("# A", "# B")).unwrap();
        File::options()
            .write(true)
            .open(&executable)
            .unwrap()
            .set_modified(original.modified().unwrap())
            .unwrap();
        let changed = executable.metadata().unwrap();
        assert_eq!(original.ino(), changed.ino());
        assert_eq!(original.len(), changed.len());
        assert_eq!(original.modified().unwrap(), changed.modified().unwrap());
        let error = runner
            .run(&["--version"], Invocation::Captured)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("does not match"));
        assert_not_run(&executable);
    }

    #[test]
    fn rejects_changed_parent_permissions() {
        let fixture = trusted_fixture();
        let project = tempdir().unwrap();
        let (mut runner, executable) = resolve_fixture(&fixture, &project);
        set_mode(fixture.path(), 0o770);
        let error = runner
            .run(&["--version"], Invocation::Captured)
            .unwrap_err();
        set_mode(fixture.path(), 0o700);
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("group- or world-writable"));
        assert_not_run(&executable);
    }

    #[test]
    fn preserves_literal_arguments_and_allows_static_native_options() {
        let fixture = trusted_fixture();
        let project = tempdir().unwrap();
        let executable = fixture.path().join("claude");
        let digest = write_sentinel(&executable);
        let alias = fixture.path().join("alias");
        symlink("claude", &alias).unwrap();
        let mut runner =
            SystemRunner::resolve("claude", project.path(), Some(&alias), Some(digest)).unwrap();
        let injected = project.path().join("injected");
        let literal = format!("text; touch '{}'", injected.display());
        let args = ["--version", "--json", "--scope", "project", &literal];
        let output = runner.run(&args, Invocation::Captured).unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, format!("{}\n", args.join("\n")).as_bytes());
        assert!(executable.with_extension("ran").exists());
        assert!(!injected.exists());
    }
}
