use crate::config::{PluginSpec, SkillsConfig};
#[cfg(unix)]
use crate::search::run_git;
#[cfg(any(unix, test))]
use serde::Deserialize;
#[cfg(any(unix, test))]
use std::collections::BTreeSet;
use std::ffi::OsStr;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const REGISTRY_URL: &str = "https://github.com/skills-yaml/registry.git";
#[cfg(unix)]
const MAIN_REF: &str = "refs/heads/main";
#[cfg(unix)]
const LEDGER: &str = "WITHDRAWN.yaml";

pub(crate) fn verify_releases(config: &SkillsConfig) -> Result<()> {
    config.validate_plugins()?;
    verify_snapshot(&config.plugins, OsStr::new(REGISTRY_URL), "https")
}

#[cfg(unix)]
fn verify_snapshot(plugins: &[PluginSpec], location: &OsStr, protocol: &str) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let snapshot = Snapshot {
        git: system_git()?,
        root: directory.path(),
        protocol,
    };
    snapshot.run(
        &["init", "--bare", "--template="],
        "initialize Registry snapshot",
    )?;

    let tags: BTreeSet<_> = plugins
        .iter()
        .map(|plugin| format!("refs/tags/{}", plugin.source.r#ref))
        .collect();
    let mut fetch = snapshot.command();
    fetch
        .args([
            "fetch",
            "--atomic",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-auto-gc",
            "--",
        ])
        .arg(location)
        .arg(format!("{MAIN_REF}:{MAIN_REF}"));
    for tag in tags {
        fetch.arg(format!("{tag}:{tag}"));
    }
    run_git(fetch, Duration::from_secs(60)).map_err(|error| {
        format!("Could not fetch Registry main and requested release tags: {error}")
    })?;

    let ledger = snapshot
        .tree_entry(MAIN_REF, LEDGER)?
        .filter(|entry| matches!(entry.mode.as_str(), "100644" | "100755") && entry.kind == "blob")
        .ok_or("Registry main has no regular WITHDRAWN.yaml ledger")?;
    let ledger_bytes = snapshot.run(
        &["cat-file", "blob", &ledger.id],
        "read Registry withdrawal ledger",
    )?;
    let withdrawn = withdrawal_coordinates(&ledger_bytes)?;
    for plugin in plugins {
        snapshot.verify_release(plugin, &withdrawn)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_snapshot(_plugins: &[PluginSpec], _location: &OsStr, _protocol: &str) -> Result<()> {
    Err("Registry provenance cannot establish trust in a Git executable on this platform".into())
}

#[cfg(unix)]
struct Snapshot<'a> {
    git: PathBuf,
    root: &'a Path,
    protocol: &'a str,
}

#[cfg(unix)]
impl Snapshot<'_> {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.git);
        command
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.join("unused-git-config"))
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", self.protocol)
            .current_dir(self.root)
            .arg("--git-dir")
            .arg(self.root.join("registry.git"))
            .args([
                "--literal-pathspecs",
                "-c",
                "http.sslVerify=true",
                "-c",
                "http.followRedirects=false",
                "-c",
                "http.lowSpeedLimit=1",
                "-c",
                "http.lowSpeedTime=15",
                "-c",
                "fetch.fsckObjects=true",
            ]);
        command
    }

    fn run(&self, arguments: &[&str], context: &str) -> Result<Vec<u8>> {
        let mut command = self.command();
        command.args(arguments);
        run_git(command, Duration::from_secs(10))
            .map_err(|error| format!("Could not {context}: {error}").into())
    }

    fn tree_entry(&self, revision: &str, path: &str) -> Result<Option<TreeEntry>> {
        let bytes = self.run(
            &["ls-tree", "-z", revision, "--", path],
            "inspect Registry tree",
        )?;
        if bytes.is_empty() {
            return Ok(None);
        }
        let entry = std::str::from_utf8(&bytes)?
            .strip_suffix('\0')
            .ok_or("Invalid Registry tree entry")?;
        let (header, listed_path) = entry
            .split_once('\t')
            .ok_or("Invalid Registry tree entry")?;
        let mut fields = header.split(' ');
        match (fields.next(), fields.next(), fields.next(), fields.next()) {
            (Some(mode), Some(kind), Some(id), None) if listed_path == path && oid(id) => {
                Ok(Some(TreeEntry {
                    mode: mode.into(),
                    kind: kind.into(),
                    id: id.into(),
                }))
            }
            _ => Err("Invalid Registry tree entry".into()),
        }
    }

    fn verify_release(&self, plugin: &PluginSpec, withdrawn: &BTreeSet<String>) -> Result<()> {
        let namespace = plugin.validate_pin()?;
        let coordinate = format!("plugin:{namespace}/{}@{}", plugin.name, plugin.version);
        if withdrawn.contains(&coordinate) {
            return Err(format!("Registry release {coordinate} has been withdrawn").into());
        }

        let tag_ref = format!("refs/tags/{}", plugin.source.r#ref);
        let tag = self.run(
            &[
                "for-each-ref",
                "--format=%(refname) %(objecttype) %(tag) %(*objecttype) %(*objectname)",
                &tag_ref,
            ],
            "inspect Registry release tag",
        )?;
        let tag = std::str::from_utf8(&tag)?;
        let prefix = format!("{tag_ref} tag {} commit ", plugin.source.r#ref);
        let revision = tag
            .strip_suffix('\n')
            .and_then(|line| line.strip_prefix(&prefix))
            .filter(|revision| oid(revision))
            .ok_or_else(|| format!("Registry release {coordinate} requires a matching annotated tag pointing to a commit"))?;
        self.run(
            &["merge-base", "--is-ancestor", revision, MAIN_REF],
            &format!("verify that Registry release {coordinate} is reachable from main"),
        )?;
        let release_tree = self
            .tree_entry(revision, &plugin.source.path)?
            .filter(|entry| entry.mode == "040000" && entry.kind == "tree")
            .ok_or_else(|| {
                format!("Registry release {coordinate} has no exact version tree at its tag")
            })?;
        let main_tree = self.tree_entry(MAIN_REF, &plugin.source.path)?;
        if main_tree.as_ref() != Some(&release_tree) {
            return Err(format!(
                "Registry release {coordinate} differs from its version tree on main"
            )
            .into());
        }
        Ok(())
    }
}

#[cfg(unix)]
#[derive(PartialEq, Eq)]
struct TreeEntry {
    mode: String,
    kind: String,
    id: String,
}

#[cfg(unix)]
fn oid(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(unix)]
fn system_git() -> Result<PathBuf> {
    // A project-controlled working directory or PATH must not choose the verifier.
    let locations = ["/usr/bin/git", "/bin/git"];
    locations
        .into_iter()
        .find_map(|path| trusted_git_path(Path::new(path)))
        .ok_or_else(|| "System Git is unavailable for Registry provenance verification".into())
}

#[cfg(unix)]
fn trusted_git_path(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;

    let path = path.canonicalize().ok()?;
    let executable = path
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.mode() & 0o111 != 0);
    let protected = path.ancestors().all(|ancestor| {
        ancestor
            .metadata()
            .is_ok_and(|metadata| metadata.uid() == 0 && metadata.mode() & 0o022 == 0)
    });
    (executable && protected).then_some(path)
}

#[cfg(any(unix, test))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WithdrawalLedger {
    schema_version: u32,
    #[serde(default)]
    withdrawn: Vec<Withdrawal>,
}

#[cfg(any(unix, test))]
#[derive(Deserialize)]
struct Withdrawal {
    coordinate: String,
    reason: String,
    withdrawn: String,
}

#[cfg(any(unix, test))]
fn withdrawal_coordinates(bytes: &[u8]) -> Result<BTreeSet<String>> {
    let ledger: WithdrawalLedger = serde_yaml::from_slice(bytes)
        .map_err(|error| format!("Invalid Registry WITHDRAWN.yaml: {error}"))?;
    if ledger.schema_version != 1 {
        return Err("Invalid Registry WITHDRAWN.yaml schema_version; expected 1".into());
    }
    let mut coordinates = BTreeSet::new();
    for entry in ledger.withdrawn {
        let coordinate = entry
            .coordinate
            .strip_prefix("plugin:")
            .unwrap_or(&entry.coordinate);
        let valid_coordinate = coordinate
            .split_once('@')
            .and_then(|(name, version)| Some((name.split_once('/')?, version)))
            .is_some_and(|((namespace, id), version)| {
                crate::linker::valid_id(namespace).is_ok()
                    && crate::linker::valid_id(id).is_ok()
                    && crate::config::valid_plugin_version(version)
            });
        let date = entry.withdrawn.as_bytes();
        let valid_date = date.len() == 10
            && date.iter().enumerate().all(|(index, byte)| match index {
                4 | 7 => *byte == b'-',
                _ => byte.is_ascii_digit(),
            });
        if !valid_coordinate
            || entry.reason.trim().is_empty()
            || !valid_date
            || !coordinates.insert(entry.coordinate)
        {
            return Err("Invalid Registry withdrawal entry in WITHDRAWN.yaml".into());
        }
    }
    Ok(coordinates)
}

#[cfg(test)]
mod ledger_tests {
    use super::*;

    fn rejects_version(coordinate: &str) {
        let ledger = format!(
            "schema_version: 1\nwithdrawn:\n- coordinate: {coordinate}\n  reason: Fixture\n  withdrawn: '2026-12-17'\n"
        );
        let error = withdrawal_coordinates(ledger.as_bytes())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Invalid Registry withdrawal entry"),
            "{error}"
        );
    }

    #[test]
    fn rejects_incomplete_plugin_withdrawal_version() {
        rejects_version("plugin:acme/toolkit@1.2");
    }

    #[test]
    fn rejects_empty_skill_withdrawal_version_component() {
        rejects_version("acme/toolkit@1..3");
    }
}

#[cfg(all(test, windows))]
#[test]
fn rejects_windows_provenance_before_starting_git() {
    let error = verify_snapshot(&[], OsStr::new("missing-local-registry"), "file")
        .unwrap_err()
        .to_string();
    assert_eq!(
        error,
        "Registry provenance cannot establish trust in a Git executable on this platform"
    );
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    const VERSION_DIR: &str = "plugins/acme/toolkit/v1.2.3";
    const RELEASE_TAG: &str = "plugin/acme/toolkit/v1.2.3";
    const EMPTY_LEDGER: &str = "schema_version: 1\nwithdrawn: []\n";

    struct RegistryFixture {
        directory: tempfile::TempDir,
    }

    impl RegistryFixture {
        fn new() -> Self {
            let fixture = Self {
                directory: tempfile::tempdir().unwrap(),
            };
            fixture.git(&["init", "--initial-branch=main", "--template="]);
            fixture.write(LEDGER, EMPTY_LEDGER);
            fixture.commit();
            fixture
        }

        fn git(&self, arguments: &[&str]) {
            let mut command = Command::new(system_git().unwrap());
            command
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env(
                    "GIT_CONFIG_GLOBAL",
                    self.directory.path().join("unused-git-config"),
                )
                .current_dir(self.directory.path())
                .args([
                    "-c",
                    "user.name=Registry Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "tag.gpgSign=false",
                ])
                .args(arguments);
            run_git(command, Duration::from_secs(10)).unwrap();
        }

        fn write(&self, path: &str, content: &str) {
            let path = self.directory.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn commit(&self) {
            self.git(&["add", "--all"]);
            self.git(&["commit", "-m", "Registry fixture"]);
        }

        fn package(&self) {
            self.write(&format!("{VERSION_DIR}/plugin.json"), "{}\n");
            self.commit();
        }

        fn tag(&self) {
            self.git(&["tag", "-a", RELEASE_TAG, "-m", "Plugin release"]);
        }

        fn published() -> Self {
            let fixture = Self::new();
            fixture.package();
            fixture.tag();
            fixture
        }

        fn verify(&self) -> Result<()> {
            self.verify_with_protocol("file")
        }

        fn verify_with_protocol(&self, protocol: &str) -> Result<()> {
            let config: SkillsConfig = serde_yaml::from_str(&format!(
                "name: example\nagents: [codex]\nplugins:\n- name: toolkit\n  version: 1.2.3\n  source:\n    marketplace: skills-yaml/registry\n    path: {VERSION_DIR}\n    ref: {RELEASE_TAG}\n"
            ))?;
            config.validate_plugins()?;
            verify_snapshot(&config.plugins, self.directory.path().as_os_str(), protocol)
        }

        fn rejects(&self, reason: &str) {
            let error = self.verify().unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn verifies_annotated_release_on_older_main_revision() {
        let fixture = RegistryFixture::published();
        fixture.write("README.md", "Release history\n");
        fixture.commit();

        fixture.verify().unwrap();
    }

    #[test]
    fn production_transport_allowlist_rejects_a_local_repository() {
        let fixture = RegistryFixture::published();
        let error = fixture
            .verify_with_protocol("https")
            .unwrap_err()
            .to_string();
        assert!(error.contains("requested release tags"), "{error}");
    }

    #[test]
    fn requires_exact_annotated_tag_and_its_original_name() {
        let fixture = RegistryFixture::new();
        fixture.package();
        fixture.rejects("requested release tags");

        fixture.git(&["branch", RELEASE_TAG]);
        fixture.rejects("requested release tags");

        fixture.git(&["tag", RELEASE_TAG]);
        fixture.rejects("matching annotated tag");

        fixture.git(&["tag", "-a", "other", "-m", "Other release"]);
        fixture.git(&[
            "update-ref",
            &format!("refs/tags/{RELEASE_TAG}"),
            "refs/tags/other",
        ]);
        fixture.rejects("matching annotated tag");
    }

    #[test]
    fn rejects_develop_only_release_and_moved_tag_without_release_tree() {
        let fixture = RegistryFixture::new();
        fixture.git(&["checkout", "-b", "develop"]);
        fixture.package();
        fixture.tag();
        fixture.rejects("reachable from main");

        fixture.git(&["checkout", "main"]);
        fixture.git(&["merge", "--ff-only", "develop"]);
        fixture.verify().unwrap();
        fixture.git(&["tag", "-fa", RELEASE_TAG, "-m", "Moved tag", "HEAD^"]);
        fixture.rejects("no exact version tree");
    }

    #[test]
    fn rejects_unrecorded_package_change_on_main() {
        let fixture = RegistryFixture::published();
        fixture.write(
            &format!("{VERSION_DIR}/plugin.json"),
            "{\"changed\":true}\n",
        );
        fixture.commit();
        fixture.rejects("differs from its version tree on main");
    }

    #[test]
    fn evaluates_withdrawal_on_main_and_ignores_unrelated_skill_coordinate() {
        let fixture = RegistryFixture::published();
        fixture.write(
            LEDGER,
            "schema_version: 1\nwithdrawn:\n- coordinate: acme/toolkit@1.2.3\n  reason: Skill only\n  withdrawn: '2026-12-17'\n",
        );
        fixture.commit();
        fixture.verify().unwrap();

        fs::remove_dir_all(fixture.directory.path().join(VERSION_DIR)).unwrap();
        fixture.write(
            LEDGER,
            "schema_version: 1\nwithdrawn:\n- coordinate: plugin:acme/toolkit@1.2.3\n  reason: Plugin withdrawal\n  withdrawn: '2026-12-17'\n",
        );
        fixture.commit();
        fixture.rejects("has been withdrawn");
    }

    #[test]
    fn refuses_missing_nonregular_and_malformed_withdrawal_ledgers() {
        let fixture = RegistryFixture::published();
        for contents in [
            "schema_version: 2\nwithdrawn: []\n",
            "schema_version: 1\nwithdrawn: {invalid: []}\n",
            "schema_version: 1\nwithdrawn: [{coordinate: plugin:acme/toolkit@1.2.3}]\n",
        ] {
            fixture.write(LEDGER, contents);
            fixture.commit();
            fixture.rejects("Invalid Registry WITHDRAWN.yaml");
        }

        fs::remove_file(fixture.directory.path().join(LEDGER)).unwrap();
        fixture.commit();
        fixture.rejects("no regular WITHDRAWN.yaml ledger");
        fixture.write("other-ledger.yaml", EMPTY_LEDGER);
        let ledger_path = fixture.directory.path().join(LEDGER);
        std::os::unix::fs::symlink("other-ledger.yaml", &ledger_path).unwrap();
        fixture.commit();
        fixture.rejects("no regular WITHDRAWN.yaml ledger");
        fs::remove_file(ledger_path).unwrap();
        fixture.write(&format!("{LEDGER}/placeholder"), EMPTY_LEDGER);
        fixture.commit();
        fixture.rejects("no regular WITHDRAWN.yaml ledger");
    }
}
