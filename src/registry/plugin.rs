use crate::config::{PluginSpec, SkillsConfig};
#[cfg(unix)]
use crate::search::run_git;
#[cfg(any(unix, test))]
use serde::Deserialize;
#[cfg(unix)]
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
#[cfg(any(unix, test))]
use std::collections::BTreeSet;
use std::ffi::OsStr;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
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
#[cfg(unix)]
const MAX_PACKAGE_FILES: usize = 256;
#[cfg(unix)]
const MAX_PACKAGE_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug)]
#[allow(
    dead_code,
    reason = "the installer integration consumes release metadata"
)]
pub(crate) struct VerifiedPluginRelease {
    pub(crate) namespace: String,
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) commit_sha: String,
    pub(crate) content_digest: String,
    pub(crate) provided_skills: Vec<String>,
    directory: tempfile::TempDir,
}

#[cfg(unix)]
impl VerifiedPluginRelease {
    #[allow(
        dead_code,
        reason = "the installer integration consumes the verified export"
    )]
    pub(crate) fn export_to(&self, destination: &Path) -> Result<()> {
        fs::DirBuilder::new().mode(0o700).create(destination)?;
        let result = (|| {
            let source = self.directory.path();
            for entry in package_entries(source)? {
                let target = destination.join(entry.path().strip_prefix(source)?);
                if entry.file_type().is_dir() {
                    fs::create_dir(target)?;
                } else {
                    let executable = entry.metadata()?.permissions().mode() & 0o111 != 0;
                    write_file(&target, &fs::read(entry.path())?, executable)?;
                }
            }
            if content_digest(destination)? != self.content_digest {
                return Err("Exported Registry package does not match its verified digest".into());
            }
            Ok(())
        })();
        if let Err(error) = result {
            fs::remove_dir_all(destination).map_err(|cleanup| {
                format!("{error}; could not remove failed Registry export: {cleanup}")
            })?;
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn verify_releases(config: &SkillsConfig) -> Result<()> {
    verify_releases_with_pins(config, &BTreeMap::new()).map(|_| ())
}

pub(crate) fn verify_releases_with_pins(
    config: &SkillsConfig,
    pins: &BTreeMap<String, String>,
) -> Result<Vec<VerifiedPluginRelease>> {
    config.validate_plugins()?;
    verify_snapshot(&config.plugins, OsStr::new(REGISTRY_URL), "https", pins)
}

#[cfg(unix)]
fn verify_snapshot(
    plugins: &[PluginSpec],
    location: &OsStr,
    protocol: &str,
    pins: &BTreeMap<String, String>,
) -> Result<Vec<VerifiedPluginRelease>> {
    let directory = private_directory()?;
    Snapshot {
        git: system_git()?,
        root: directory.path(),
        protocol,
    }
    .verify(plugins, location, pins)
}

#[cfg(not(unix))]
fn verify_snapshot(
    _plugins: &[PluginSpec],
    _location: &OsStr,
    _protocol: &str,
    _pins: &BTreeMap<String, String>,
) -> Result<Vec<VerifiedPluginRelease>> {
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
    fn verify(
        &self,
        plugins: &[PluginSpec],
        location: &OsStr,
        pins: &BTreeMap<String, String>,
    ) -> Result<Vec<VerifiedPluginRelease>> {
        self.run(
            &["init", "--bare", "--template="],
            "initialize Registry snapshot",
        )?;

        let tags: BTreeSet<_> = plugins
            .iter()
            .map(|plugin| format!("refs/tags/{}", plugin.source.r#ref))
            .collect();
        let mut fetch = self.command();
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

        let ledger = self
            .tree_entry(MAIN_REF, LEDGER)?
            .filter(|entry| {
                matches!(entry.mode.as_str(), "100644" | "100755") && entry.kind == "blob"
            })
            .ok_or("Registry main has no regular WITHDRAWN.yaml ledger")?;
        let ledger_bytes = self.run(
            &["cat-file", "blob", &ledger.id],
            "read Registry withdrawal ledger",
        )?;
        let withdrawn = withdrawal_coordinates(&ledger_bytes)?;
        plugins
            .iter()
            .map(|plugin| self.verify_release(plugin, &withdrawn, pins))
            .collect()
    }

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
                "-c",
                "fetch.fsck.badFilemode=error",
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
        let (listed_path, entry) = TreeEntry::parse(entry)?;
        if listed_path != path {
            return Err("Invalid Registry tree entry".into());
        }
        Ok(Some(entry))
    }

    fn verify_release(
        &self,
        plugin: &PluginSpec,
        withdrawn: &BTreeSet<String>,
        pins: &BTreeMap<String, String>,
    ) -> Result<VerifiedPluginRelease> {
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
        if let Some(expected) = pins.get(&coordinate) {
            if !oid(expected) || expected != revision {
                return Err(format!(
                    "Registry release {coordinate} does not match its locked commit SHA: expected {expected}, resolved {revision}"
                )
                .into());
            }
        }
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
        let directory = private_directory()?;
        let root = directory.path();
        self.export_tree(&release_tree.id, root)
            .map_err(|error| format!("Registry release {coordinate}: {error}"))?;
        let provided_skills = validate_content(root, plugin)
            .map_err(|error| format!("Registry release {coordinate}: {error}"))?;
        Ok(VerifiedPluginRelease {
            namespace: namespace.into(),
            id: plugin.name.clone(),
            version: plugin.version.clone(),
            commit_sha: revision.into(),
            content_digest: content_digest(root)?,
            provided_skills,
            directory,
        })
    }

    fn export_tree(&self, tree_id: &str, destination: &Path) -> Result<()> {
        let bytes = self.run(
            &["ls-tree", "-r", "-t", "-z", tree_id],
            "list verified Registry package",
        )?;
        let listing = std::str::from_utf8(&bytes)?;
        let mut files = 0;
        let mut size = 0;
        for record in listing.split_inclusive('\0') {
            let (path, entry) = TreeEntry::parse(
                record
                    .strip_suffix('\0')
                    .ok_or("Invalid Registry tree entry")?,
            )?;
            if !normalized_path(path) {
                return Err(format!("Unsafe Registry tree path: {path:?}").into());
            }
            let target = destination.join(path);
            match (entry.mode.as_str(), entry.kind.as_str()) {
                ("040000", "tree") => fs::create_dir(target)?,
                ("100644" | "100755", "blob") => {
                    files += 1;
                    if files > MAX_PACKAGE_FILES {
                        return Err("Registry package exceeds the file limit".into());
                    }
                    let content = self.run(
                        &["cat-file", "blob", &entry.id],
                        "read verified Registry package file",
                    )?;
                    size += content.len();
                    if size > MAX_PACKAGE_BYTES {
                        return Err("Registry package exceeds the size limit".into());
                    }
                    write_file(&target, &content, entry.mode == "100755")?;
                }
                _ => return Err(format!("Unsafe Registry tree entry: {path:?}").into()),
            }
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
impl TreeEntry {
    fn parse(record: &str) -> Result<(&str, Self)> {
        let (header, path) = record
            .split_once('\t')
            .ok_or("Invalid Registry tree entry")?;
        let mut fields = header.split(' ');
        match (fields.next(), fields.next(), fields.next(), fields.next()) {
            (Some(mode), Some(kind), Some(id), None) if oid(id) => Ok((
                path,
                Self {
                    mode: mode.into(),
                    kind: kind.into(),
                    id: id.into(),
                },
            )),
            _ => Err("Invalid Registry tree entry".into()),
        }
    }
}

#[cfg(unix)]
fn private_directory() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
}

#[cfg(unix)]
fn normalized_path(path: &str) -> bool {
    !path.contains('\\') && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

#[cfg(unix)]
fn write_file(path: &Path, content: &[u8], executable: bool) -> Result<()> {
    let mut file = fs::File::create_new(path)?;
    file.write_all(content)?;
    file.set_permissions(fs::Permissions::from_mode(if executable {
        0o755
    } else {
        0o644
    }))?;
    Ok(())
}

#[cfg(unix)]
fn package_entries(root: &Path) -> Result<Vec<walkdir::DirEntry>> {
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err("Registry package root must be a real directory".into());
    }
    let mut entries = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false).min_depth(1) {
        let entry = entry?;
        let kind = entry.file_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(format!("Unsafe Registry package entry: {:?}", entry.path()).into());
        }
        entries.push(entry);
    }
    entries.sort_unstable_by(|a, b| a.path().as_os_str().cmp(b.path().as_os_str()));
    Ok(entries)
}

#[cfg(unix)]
fn content_digest(root: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    for entry in package_entries(root)? {
        let path = entry
            .path()
            .strip_prefix(root)?
            .to_str()
            .filter(|path| normalized_path(path))
            .ok_or("Invalid Registry package path")?;
        // Git records the entry type and executable bit, independently of umask.
        let (mode, content): (u32, Vec<u8>) = if entry.file_type().is_dir() {
            (0o040000, Vec::new())
        } else {
            let mode = if entry.metadata()?.permissions().mode() & 0o111 != 0 {
                0o100755
            } else {
                0o100644
            };
            (mode, fs::read(entry.path())?)
        };
        hasher.update(mode.to_be_bytes());
        hasher.update((path.len() as u64).to_be_bytes());
        hasher.update(path.as_bytes());
        hasher.update((content.len() as u64).to_be_bytes());
        hasher.update(content);
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

#[cfg(unix)]
fn validate_content(root: &Path, plugin: &PluginSpec) -> Result<Vec<String>> {
    let mut provided_skills = BTreeSet::new();
    for entry in package_entries(root)? {
        let relative = entry.path().strip_prefix(root)?;
        let path = relative.to_str().ok_or("Invalid Registry package path")?;
        let directory = entry.file_type().is_dir();
        if ["hooks", "hooks.json", "mcp.json", ".mcp.json", ".lsp.json"]
            .iter()
            .any(|name| entry.file_name().eq_ignore_ascii_case(name))
        {
            return Err(format!("Forbidden Registry package entry: {path:?}").into());
        }
        if !directory
            && !relative.starts_with("skills")
            && entry.metadata()?.permissions().mode() & 0o111 != 0
        {
            return Err(format!("Executable outside embedded Registry skills: {path:?}").into());
        }
        match path {
            "plugin.json"
            | ".claude-plugin/plugin.json"
            | ".codex-plugin/plugin.json"
            | "gemini-extension.json"
                if !directory =>
            {
                validate_manifest(root, path, plugin)?
            }
            "README.md" | "LICENSE" if !directory => {}
            "skills" | "agents" | ".claude-plugin" | ".codex-plugin" if directory => {}
            _ if path.starts_with("skills/") => {
                let skill_path = &path["skills/".len()..];
                if !skill_path.contains('/') {
                    if !directory || crate::linker::valid_id(skill_path).is_err() {
                        return Err(format!("Invalid embedded Registry skill: {path:?}").into());
                    }
                    let skill_file = entry.path().join("SKILL.md");
                    let skill = fs::read_to_string(&skill_file).map_err(|error| {
                        format!("Invalid embedded skill {path:?}/SKILL.md: {error}")
                    })?;
                    let metadata: serde_yaml::Mapping = serde_yaml::from_str(
                        frontmatter(&skill)?.ok_or("Embedded SKILL.md requires frontmatter")?,
                    )?;
                    if metadata.get("name").and_then(serde_yaml::Value::as_str) != Some(skill_path)
                    {
                        return Err(
                            format!("Embedded Registry skill identity mismatch: {path:?}").into(),
                        );
                    }
                    provided_skills.insert(skill_path.to_owned());
                }
            }
            _ if path.starts_with("agents/") => {
                if !directory {
                    validate_agent(entry.path())?;
                }
            }
            _ => return Err(format!("Unexpected Registry package entry: {path:?}").into()),
        }
    }
    if !root.join("plugin.json").is_file() {
        return Err("Registry package requires a root plugin.json manifest".into());
    }
    Ok(provided_skills.into_iter().collect())
}

#[cfg(unix)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginManifest {
    name: String,
    version: String,
    skills: Option<ManifestPaths>,
    agents: Option<ManifestPaths>,
    #[serde(rename = "description")]
    _description: Option<serde::de::IgnoredAny>,
    #[serde(rename = "author")]
    _author: Option<serde::de::IgnoredAny>,
    #[serde(rename = "homepage")]
    _homepage: Option<serde::de::IgnoredAny>,
    #[serde(rename = "repository")]
    _repository: Option<serde::de::IgnoredAny>,
    #[serde(rename = "license")]
    _license: Option<serde::de::IgnoredAny>,
    #[serde(rename = "keywords")]
    _keywords: Option<serde::de::IgnoredAny>,
}

#[cfg(unix)]
#[derive(Deserialize)]
#[serde(untagged)]
enum ManifestPaths {
    One(String),
    Many(Vec<String>),
}

#[cfg(unix)]
fn validate_manifest(root: &Path, path: &str, plugin: &PluginSpec) -> Result<()> {
    let bytes = fs::read(root.join(path))?;
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Err(format!("Invalid Registry manifest {path:?}: expected a JSON object").into());
    }
    let manifest: PluginManifest = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Invalid Registry manifest {path:?}: {error}"))?;
    if manifest.name != plugin.name || manifest.version != plugin.version {
        return Err(format!("Registry manifest identity mismatch: {path:?}").into());
    }
    for (area, paths) in [("skills", manifest.skills), ("agents", manifest.agents)] {
        let paths = match paths {
            Some(ManifestPaths::One(path)) => vec![path],
            Some(ManifestPaths::Many(paths)) => paths,
            None => continue,
        };
        for value in paths {
            // Native loaders must discover agents and skills only in their validated areas.
            if !normalized_path(&value)
                || value.contains(':')
                || !Path::new(&value).starts_with(area)
                || !root.join(&value).exists()
            {
                return Err(
                    format!("Invalid Registry manifest path in {path:?}: {value:?}").into(),
                );
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn frontmatter(text: &str) -> Result<Option<&str>> {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let mut lines = text.split_inclusive('\n');
    let Some(opening) = lines.next().filter(|line| line.trim_end() == "---") else {
        return Ok(None);
    };
    let mut end = opening.len();
    for line in lines {
        if matches!(line, "---\n" | "---\r\n" | "---") {
            return Ok(Some(&text[opening.len()..end]));
        }
        end += line.len();
    }
    Err("Unclosed Registry package frontmatter".into())
}

#[cfg(unix)]
fn validate_agent(path: &Path) -> Result<()> {
    let text = fs::read_to_string(path)?;
    let metadata = match path.extension().and_then(OsStr::to_str) {
        Some("md") => frontmatter(&text)?,
        Some("yaml" | "yml") => Some(text.as_str()),
        _ => return Err(format!("Invalid Registry agent definition: {path:?}").into()),
    };
    if let Some(metadata) = metadata {
        let metadata: serde_yaml::Mapping = serde_yaml::from_str(metadata)?;
        for key in metadata.keys() {
            if !matches!(
                key.as_str(),
                Some("name" | "description" | "model" | "tools" | "skills")
            ) {
                return Err(
                    format!("Forbidden Registry agent metadata key {key:?} in {path:?}").into(),
                );
            }
        }
    }
    Ok(())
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
    let error = verify_snapshot(
        &[],
        OsStr::new("missing-local-registry"),
        "file",
        &BTreeMap::new(),
    )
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

    const VERSION_DIR: &str = "plugins/acme/toolkit/v1.2.3";
    const RELEASE_TAG: &str = "plugin/acme/toolkit/v1.2.3";
    const COORDINATE: &str = "plugin:acme/toolkit@1.2.3";
    const EMPTY_LEDGER: &str = "schema_version: 1\nwithdrawn: []\n";
    const MANIFEST: &str = r#"{"name":"toolkit","version":"1.2.3"}"#;
    const SKILL: &str = "---\nname: fix-bug\n---\nFix a bug.\n";

    const FIXTURE_GIT: &str = "/usr/bin/git";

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

        fn git(&self, arguments: &[&str]) -> String {
            let mut command = Command::new(FIXTURE_GIT);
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
            String::from_utf8(run_git(command, Duration::from_secs(10)).unwrap()).unwrap()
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
            self.write(&format!("{VERSION_DIR}/plugin.json"), MANIFEST);
            self.write(&format!("{VERSION_DIR}/skills/fix-bug/SKILL.md"), SKILL);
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

        fn verify(&self) -> Result<Vec<VerifiedPluginRelease>> {
            self.verify_with_protocol("file")
        }

        fn config() -> SkillsConfig {
            serde_yaml::from_str(&format!(
                "name: example\nagents: [codex]\nplugins:\n- name: toolkit\n  version: 1.2.3\n  source:\n    marketplace: skills-yaml/registry\n    path: {VERSION_DIR}\n    ref: {RELEASE_TAG}\n"
            ))
            .unwrap()
        }

        fn verify_with_protocol(&self, protocol: &str) -> Result<Vec<VerifiedPluginRelease>> {
            self.verify_with_pins(&Self::config(), protocol, &BTreeMap::new())
        }

        fn verify_with_pins(
            &self,
            config: &SkillsConfig,
            protocol: &str,
            pins: &BTreeMap<String, String>,
        ) -> Result<Vec<VerifiedPluginRelease>> {
            config.validate_plugins()?;
            let directory = private_directory()?;
            Snapshot {
                git: PathBuf::from(FIXTURE_GIT),
                root: directory.path(),
                protocol,
            }
            .verify(&config.plugins, self.directory.path().as_os_str(), pins)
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
    fn returns_verified_metadata_and_exports_only_the_selected_version() {
        let fixture = RegistryFixture::new();
        fixture.package();
        fixture.write(
            &format!("{VERSION_DIR}/skills/review-changes/SKILL.md"),
            "---\nname: review-changes\n---\nReview changes.\n",
        );
        fixture.write(
            &format!("{VERSION_DIR}/skills/fix-bug/references/SKILL.md"),
            "Nested documentation\n",
        );
        fixture.write(
            &format!("{VERSION_DIR}/agents/reviewer.md"),
            "---\nname: reviewer\n---\nDiscuss hooks and MCP servers.\n",
        );
        fixture.write(
            &format!("{VERSION_DIR}/.codex-plugin/plugin.json"),
            r#"{"name":"toolkit","version":"1.2.3","skills":["skills/fix-bug"],"agents":"agents"}"#,
        );
        fixture.write(
            &format!("{VERSION_DIR}/skills/fix-bug/scripts/run"),
            "exit 0",
        );
        let script = "skills/fix-bug/scripts/run";
        fs::set_permissions(
            fixture.directory.path().join(VERSION_DIR).join(script),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        fixture.write("plugins/acme/toolkit/v9.0.0/README.md", "Other version\n");
        fixture.commit();
        fixture.tag();

        let releases = fixture.verify().unwrap();
        let [release] = releases.as_slice() else {
            panic!("expected one release")
        };
        assert_eq!(release.namespace, "acme");
        assert_eq!(release.id, "toolkit");
        assert_eq!(release.version, "1.2.3");
        assert_eq!(
            release.commit_sha,
            fixture.git(&["rev-parse", "HEAD"]).trim()
        );
        assert_eq!(release.provided_skills, ["fix-bug", "review-changes"]);
        let digest = release.content_digest.strip_prefix("sha256:").unwrap();
        assert_eq!(digest.len(), 64);
        assert!(digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
        assert_eq!(
            release.content_digest,
            fixture.verify().unwrap()[0].content_digest
        );
        drop(fixture);

        let output = tempfile::tempdir().unwrap();
        let path = output.path().join("package");
        release.export_to(&path).unwrap();
        assert_eq!(content_digest(&path).unwrap(), release.content_digest);
        assert_eq!(
            fs::read_to_string(path.join("plugin.json")).unwrap(),
            MANIFEST
        );
        assert_eq!(
            fs::metadata(path.join(script))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert!(!path.join("README.md").exists());
        assert!(!path.join("plugins").exists());
        assert!(!path.join(LEDGER).exists());
    }

    #[test]
    fn rejects_same_version_retag_with_identical_tree_and_preserves_pin() {
        let fixture = RegistryFixture::published();
        let config = RegistryFixture::config();
        let sha = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();
        let pins = BTreeMap::from([(COORDINATE.to_owned(), sha.clone())]);
        let original = fixture.verify_with_pins(&config, "file", &pins).unwrap();
        assert_eq!(original[0].commit_sha, sha);

        fixture.write("README.md", "Unrelated change\n");
        fixture.commit();
        fixture.git(&["tag", "-fa", RELEASE_TAG, "-m", "Moved tag"]);
        assert_eq!(
            fixture.verify().unwrap()[0].content_digest,
            original[0].content_digest
        );
        let error = fixture
            .verify_with_pins(&config, "file", &pins)
            .unwrap_err()
            .to_string();
        assert!(error.contains("locked commit SHA"), "{error}");
        assert_eq!(pins[COORDINATE], sha);
    }

    #[test]
    fn rejects_malformed_pin_and_resolves_explicitly_selected_version() {
        let fixture = RegistryFixture::published();
        let mut config = RegistryFixture::config();
        let pins = BTreeMap::from([(COORDINATE.to_owned(), "not-a-sha".to_owned())]);
        let error = fixture
            .verify_with_pins(&config, "file", &pins)
            .unwrap_err()
            .to_string();
        assert!(error.contains("locked commit SHA"), "{error}");

        let selected = &mut config.plugins[0];
        selected.version = "1.2.4".into();
        selected.source.path = VERSION_DIR.replace("1.2.3", "1.2.4");
        selected.source.r#ref = RELEASE_TAG.replace("1.2.3", "1.2.4");
        fixture.write(
            &format!("{}/plugin.json", selected.source.path),
            &MANIFEST.replace("1.2.3", "1.2.4"),
        );
        fixture.commit();
        fixture.git(&["tag", "-a", &selected.source.r#ref, "-m", "New version"]);
        let releases = fixture.verify_with_pins(&config, "file", &pins).unwrap();
        assert_eq!(releases[0].version, "1.2.4");
    }

    #[test]
    fn verifies_declarations_before_fetching() {
        let mut config = RegistryFixture::config();
        config.plugins.push(config.plugins[0].clone());
        let error = verify_releases_with_pins(&config, &BTreeMap::new())
            .unwrap_err()
            .to_string();
        assert!(error.contains("Duplicate plugin target"), "{error}");
        config.plugins[1].source.path = "plugins/acme/toolkit/latest".into();
        let error = verify_releases(&config).unwrap_err().to_string();
        assert!(error.contains("source path must match"), "{error}");
    }

    #[test]
    fn digest_detects_content_path_mode_and_directory_changes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        write_file(&path, b"content", false).unwrap();
        let initial = content_digest(root.path()).unwrap();
        fs::write(&path, "updated").unwrap();
        assert_ne!(initial, content_digest(root.path()).unwrap());
        fs::write(&path, "content").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_ne!(initial, content_digest(root.path()).unwrap());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        fs::create_dir(root.path().join("empty")).unwrap();
        assert_ne!(initial, content_digest(root.path()).unwrap());
        fs::remove_dir(root.path().join("empty")).unwrap();
        fs::rename(path, root.path().join("other")).unwrap();
        assert_ne!(initial, content_digest(root.path()).unwrap());
    }

    #[test]
    fn export_preserves_existing_destinations_and_removes_a_failed_copy() {
        let fixture = RegistryFixture::published();
        let release = fixture.verify().unwrap().pop().unwrap();
        let output = tempfile::tempdir().unwrap();
        let file = output.path().join("existing");
        fs::write(&file, "keep").unwrap();
        let link = output.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        for path in [&file, &link] {
            let error = release.export_to(path).unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                std::io::ErrorKind::AlreadyExists
            );
        }
        assert_eq!(fs::read_link(link).unwrap(), file);
        assert_eq!(fs::read_to_string(file).unwrap(), "keep");

        fs::write(release.directory.path().join("plugin.json"), "changed").unwrap();
        let missing = output.path().join("fresh");
        let error = release.export_to(&missing).unwrap_err().to_string();
        assert!(error.contains("verified digest"), "{error}");
        assert!(!missing.exists());
    }

    #[test]
    fn rejects_invalid_embedded_skills() {
        for (path, content, reason) in [
            (
                "skills/Bad-id/SKILL.md",
                SKILL,
                "Invalid embedded Registry skill",
            ),
            (
                "skills/no-manifest/README.md",
                "Missing manifest",
                "SKILL.md",
            ),
            ("skills/wrong-name/SKILL.md", SKILL, "identity mismatch"),
            ("skills/file", SKILL, "Invalid embedded Registry skill"),
        ] {
            rejects_content(path, content, reason);
        }
    }

    fn rejects_content(path: &str, content: &str, reason: &str) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let skill = root.join("skills/fix-bug/SKILL.md");
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(skill, SKILL).unwrap();
        fs::write(root.join("plugin.json"), MANIFEST).unwrap();
        let entry = root.join(path);
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(entry, content).unwrap();
        let error = validate_content(root, &RegistryFixture::config().plugins[0])
            .unwrap_err()
            .to_string();
        assert!(error.contains(reason), "{path}: {error}");
    }

    #[test]
    fn rejects_forbidden_plugin_content() {
        for path in [
            "hooks/on-start",
            ".mcp.json",
            ".lsp.json",
            "skills/fix-bug/hooks.json",
        ] {
            rejects_content(path, "{}", "Forbidden Registry package entry");
        }
        rejects_content("settings.json", "{}", "Unexpected Registry package entry");
        rejects_content(
            ".codex-plugin/extra.json",
            "{}",
            "Unexpected Registry package entry",
        );
        rejects_content(
            "agents/reviewer.md",
            "\u{feff}---\nhooks: {}\n---\n",
            "Forbidden Registry agent metadata key",
        );
        rejects_content(
            "agents/reviewer.yaml",
            "mcpServers: {}\n",
            "Forbidden Registry agent metadata key",
        );
        rejects_content(
            ".claude-plugin/plugin.json",
            r#"{"name":"other","version":"1.2.3"}"#,
            "identity mismatch",
        );
        rejects_content(
            "plugin.json",
            r#"["toolkit", "1.2.3"]"#,
            "expected a JSON object",
        );
        for key in ["hooks", "mcpServers", "lspServers", "commands", "name"] {
            let manifest = format!(r#"{{"name":"toolkit","version":"1.2.3","{key}":"other"}}"#);
            rejects_content("plugin.json", &manifest, "Invalid Registry manifest");
        }

        let fixture = RegistryFixture::new();
        fixture.package();
        let path = format!("{VERSION_DIR}/README.md");
        fixture.write(&path, "README\n");
        fs::set_permissions(
            fixture.directory.path().join(path),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        fixture.commit();
        fixture.tag();
        fixture.rejects("Executable outside embedded Registry skills");
    }

    #[test]
    fn rejects_invalid_manifest_paths() {
        for path in [
            "skills/../other",
            "/skills",
            "https://example.invalid/skills",
            "skills//fix-bug",
            r"skills\fix-bug",
            "README.md",
        ] {
            let manifest =
                serde_json::json!({"name": "toolkit", "version": "1.2.3", "skills": [path]});
            rejects_content(
                "plugin.json",
                &manifest.to_string(),
                "Invalid Registry manifest path",
            );
        }
    }

    #[test]
    fn rejects_unsafe_tree_entries() {
        for target in ["../../outside", "plugin.json"] {
            let fixture = RegistryFixture::new();
            fixture.package();
            let link = fixture.directory.path().join(VERSION_DIR).join("link");
            std::os::unix::fs::symlink(target, link).unwrap();
            fixture.commit();
            fixture.tag();
            fixture.rejects("Unsafe Registry tree entry");
        }

        let fixture = RegistryFixture::new();
        fixture.package();
        fixture.git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            "160000",
            fixture.git(&["rev-parse", "HEAD"]).trim(),
            &format!("{VERSION_DIR}/submodule"),
        ]);
        fixture.git(&["commit", "-m", "Add gitlink"]);
        fixture.tag();
        fixture.rejects("Unsafe Registry tree entry");

        for path in [
            "",
            "/file",
            "./file",
            "../file",
            "skills/../file",
            "file//other",
            "file/",
            r"file\..\other",
        ] {
            assert!(!normalized_path(path), "{path:?}");
        }
    }

    #[test]
    fn refuses_oversized_package() {
        let fixture = RegistryFixture::new();
        fixture.package();
        for name in ["first", "second"] {
            let path = format!("{VERSION_DIR}/skills/fix-bug/{name}");
            let bytes = vec![b'x'; MAX_PACKAGE_BYTES / 2];
            fs::write(fixture.directory.path().join(path), bytes).unwrap();
        }
        fixture.commit();
        fixture.tag();
        fixture.rejects("Registry package exceeds the size limit");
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
