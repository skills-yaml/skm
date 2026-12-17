use crate::config::{supports_plugins, PluginSource, PluginSpec};
use crate::installer::{read_regular_optional, validate_parent, LOCKFILE_NAME};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const JOURNAL: &str = "skills.lock.yaml.recovery";
const SCOPE_LOCK: &str = "skills.lock.yaml.lock";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Scope {
    Project,
    User,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Ownership {
    SkmOwned,
    External,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Status {
    Installed,
    ManualActionRequired,
    RequiresGlobal,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Release {
    pub(crate) namespace: String,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) source: PluginSource,
    pub(crate) resolved_sha: String,
    pub(crate) provided_skills: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct PluginLock {
    #[serde(flatten)]
    pub(crate) release: Release,
    pub(crate) agents: BTreeMap<String, AgentState>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentState {
    pub(crate) requested_scope: Scope,
    pub(crate) actual_scope: Option<Scope>,
    pub(crate) native_id: Option<String>,
    pub(crate) ownership: Option<Ownership>,
    pub(crate) verified: Option<VerifiedInstallation>,
    pub(crate) status: Status,
    pub(crate) reason: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct VerifiedInstallation {
    #[serde(flatten)]
    pub(crate) release: Release,
    pub(crate) actual_scope: Scope,
    pub(crate) native_id: String,
    pub(crate) ownership: Ownership,
}

pub(crate) fn decode_plugins(lock: &Value) -> Result<Vec<PluginLock>> {
    let records = lock
        .get("plugins")
        .and_then(Value::as_sequence)
        .filter(|records| !records.is_empty())
        .ok_or("unsupported lockfile schema: 2 requires a nonempty plugins list")?;
    let plugins: Vec<PluginLock> = serde_yaml::from_value(Value::Sequence(records.clone()))
        .map_err(|error| format!("Invalid plugin lock records: {error}"))?;
    validate_plugins(&plugins)?;
    Ok(plugins)
}

fn validate_plugins(plugins: &[PluginLock]) -> Result<()> {
    let mut targets = BTreeSet::new();
    for plugin in plugins {
        let release = &plugin.release;
        validate_release(release)?;
        if plugin.agents.is_empty() {
            return Err(format!("Plugin lock record '{}' has no agents", release.id).into());
        }
        for (agent, state) in &plugin.agents {
            if !targets.insert((&release.namespace, &release.id, agent)) {
                return Err(
                    format!("Duplicate plugin lock target '{}': {agent}", release.id).into(),
                );
            }
            validate_agent_state(release, agent, state).map_err(|error| {
                format!(
                    "Invalid plugin lock target '{}' for '{agent}': {error}",
                    release.id
                )
            })?;
        }
    }
    Ok(())
}

fn validate_release(release: &Release) -> Result<()> {
    let pin = PluginSpec {
        name: release.name.clone(),
        version: release.version.clone(),
        source: release.source.clone(),
        agents: None,
    };
    if pin.validate_pin()? != release.namespace || release.id != release.name {
        return Err("Plugin lock release identity does not match its pin".into());
    }
    if release.resolved_sha.len() != 40
        || !release
            .resolved_sha
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("Plugin lock release requires a full Git commit SHA".into());
    }
    let mut skills = BTreeSet::new();
    for skill in &release.provided_skills {
        crate::linker::validate_skill_name(skill)?;
        let (namespace, name) = skill
            .split_once('/')
            .ok_or("Expected a namespaced provided skill ID")?;
        crate::linker::valid_id(namespace)?;
        crate::linker::valid_id(name)?;
        if !skills.insert(skill) {
            return Err(format!("Duplicate provided skill ID '{skill}'").into());
        }
    }
    Ok(())
}

fn validate_agent_state(release: &Release, agent: &str, state: &AgentState) -> Result<()> {
    if !supports_plugins(agent) {
        return Err("Unsupported plugin agent".into());
    }
    if state.status != Status::Installed && state.reason.trim().is_empty() {
        return Err("Incomplete plugin target requires a reason".into());
    }
    if let Some(verified) = &state.verified {
        validate_release(&verified.release)?;
        if verified.release.namespace != release.namespace
            || verified.release.id != release.id
            || verified.actual_scope != state.requested_scope
            || Some(verified.actual_scope) != state.actual_scope
            || verified.native_id.trim().is_empty()
            || Some(verified.native_id.as_str()) != state.native_id.as_deref()
            || Some(verified.ownership) != state.ownership
        {
            return Err("Contradictory verified plugin ownership evidence".into());
        }
        if (state.status == Status::Installed || verified.release.version == release.version)
            && verified.release != *release
        {
            return Err("Verified plugin release does not match the requested pin".into());
        }
    } else if state.status == Status::Installed
        || state.actual_scope.is_some()
        || state.native_id.is_some()
        || state.ownership.is_some()
    {
        return Err("Missing verified plugin ownership evidence".into());
    }
    Ok(())
}

pub(crate) fn validate_scope(scope: Scope, plugins: &[PluginLock]) -> Result<()> {
    if plugins
        .iter()
        .flat_map(|plugin| plugin.agents.values())
        .any(|state| state.requested_scope != scope)
    {
        return Err(format!("Plugin lock requested scope does not match {scope:?} scope").into());
    }
    Ok(())
}

pub(crate) fn encode_lock(
    base: Option<Value>,
    scope: Scope,
    plugins: &[PluginLock],
) -> Result<Option<Vec<u8>>> {
    if scope == Scope::User && plugins.is_empty() {
        return Ok(None);
    }
    validate_plugins(plugins)?;
    validate_scope(scope, plugins)?;
    let mut base = match base {
        Some(base) => base,
        None if scope == Scope::User => serde_yaml::from_str("schema_version: 2\nkind: skills\n")?,
        None => return Err("Project plugin lock requires ordinary lock fields".into()),
    };
    let fields = base.as_mapping_mut().ok_or("Expected a lock mapping")?;
    if plugins.is_empty() {
        fields.insert("schema_version".into(), 1.into());
        fields.remove("plugins");
    } else {
        fields.insert("schema_version".into(), 2.into());
        fields.insert("plugins".into(), serde_yaml::to_value(plugins)?);
    }
    Ok(Some(serde_yaml::to_string(&base)?.into_bytes()))
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecoveryJournal {
    pub(crate) scope: Scope,
    pub(crate) manifest: Vec<u8>,
    pub(crate) previous_lock: Option<Vec<u8>>,
    pub(crate) links: BTreeMap<PathBuf, Option<PathBuf>>,
    pub(crate) native: BTreeMap<String, Value>,
}

pub(crate) fn read_journal(root: &Path) -> Result<Option<RecoveryJournal>> {
    validate_root(root)?;
    let path = root.join(JOURNAL);
    read_regular_optional(&path)?
        .map(|bytes| {
            serde_yaml::from_slice(&bytes).map_err(|error| {
                format!(
                    "Invalid plugin recovery journal {}: {error}",
                    path.display()
                )
                .into()
            })
        })
        .transpose()
}

pub(crate) fn require_no_journal(root: &Path) -> Result<()> {
    if read_journal(root)?.is_some() {
        return Err(format!(
            "Pending plugin recovery journal at {}. Resolve recovery before retrying.",
            root.join(JOURNAL).display()
        )
        .into());
    }
    Ok(())
}

// Consumed by T6 plugin engine
#[allow(dead_code)]
pub(crate) fn write_journal(root: &Path, journal: &RecoveryJournal) -> Result<()> {
    require_no_journal(root)?;
    atomic_write(
        root,
        &root.join(JOURNAL),
        None,
        serde_yaml::to_string(journal)?.as_bytes(),
    )
}

// Consumed by T6 plugin engine
#[allow(dead_code)]
pub(crate) fn clear_journal(root: &Path) -> Result<()> {
    if read_journal(root)?.is_some() {
        fs::remove_file(root.join(JOURNAL))?;
        sync_directory(root)?;
    }
    Ok(())
}

// Consumed by T6 plugin engine
#[allow(dead_code)]
pub(crate) fn write_lock(
    root: &Path,
    expected: Option<&[u8]>,
    desired: Option<&[u8]>,
) -> Result<()> {
    for bytes in expected.into_iter().chain(desired) {
        crate::installer::parse_lock(bytes, crate::installer::LegacyLockKind::Skills)?;
    }
    let path = root.join(LOCKFILE_NAME);
    if let Some(bytes) = desired.filter(|bytes| Some(*bytes) != expected) {
        return atomic_write(root, &path, expected, bytes);
    }
    require_snapshot(root, &path, expected)?;
    if desired.is_none() && expected.is_some() {
        fs::remove_file(&path)?;
        sync_directory(root)?;
    }
    Ok(())
}

fn atomic_write(root: &Path, path: &Path, expected: Option<&[u8]>, bytes: &[u8]) -> Result<()> {
    require_snapshot(root, path, expected)?;
    let mut temp = tempfile::NamedTempFile::new_in(root)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    require_snapshot(root, path, expected)?;
    if expected.is_some() {
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    sync_directory(root)
}

fn require_snapshot(root: &Path, path: &Path, expected: Option<&[u8]>) -> Result<()> {
    validate_root(root)?;
    validate_parent(root, path)?;
    if read_regular_optional(path)?.as_deref() != expected {
        return Err(format!("{} changed after planning; retry", path.display()).into());
    }
    Ok(())
}

fn validate_root(root: &Path) -> Result<()> {
    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(format!("Unsafe lock parent: {}", root.display()).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn sync_directory(root: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(root)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}

// Hold this file through snapshotting, writes, and journal cleanup.
pub(crate) fn acquire_scope_lock(root: &Path) -> Result<File> {
    validate_root(root)?;
    let path = root.join(SCOPE_LOCK);
    let require_regular = || -> Result<()> {
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(format!("Expected a regular file: {}", path.display()).into());
        }
        Ok(())
    };
    match fs::symlink_metadata(&path) {
        Ok(_) => require_regular()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err("Another plugin writer holds the scope lock".into())
        }
        Err(TryLockError::Error(error)) => return Err(error.into()),
    }
    validate_root(root)?;
    require_regular()?;
    if !lock.metadata()?.is_file()
        || same_file::Handle::from_file(lock.try_clone()?)? != same_file::Handle::from_path(&path)?
    {
        return Err(format!("Scope lock changed while opening {}", path.display()).into());
    }
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY: &[u8] =
        include_bytes!("../../tests/fixtures/plugin_compatibility/skills.lock.yaml");

    fn plugin(scope: Scope) -> PluginLock {
        PluginLock {
            release: Release {
                namespace: "workspace".into(),
                id: "toolkit".into(),
                name: "toolkit".into(),
                version: "1.0.0".into(),
                source: PluginSource {
                    marketplace: "skills-yaml/registry".into(),
                    path: "plugins/workspace/toolkit/v1.0.0".into(),
                    r#ref: "plugin/workspace/toolkit/v1.0.0".into(),
                },
                resolved_sha: "a".repeat(40),
                provided_skills: vec!["workspace/write-spec".into()],
            },
            agents: BTreeMap::from([(
                "claude".into(),
                AgentState {
                    requested_scope: scope,
                    actual_scope: None,
                    native_id: None,
                    ownership: None,
                    verified: None,
                    status: Status::Failed,
                    reason: "Retry needed".into(),
                },
            )]),
        }
    }

    #[test]
    fn project_lock_round_trip_preserves_legacy_bytes_and_metadata() {
        let plugin = plugin(Scope::Project);
        for suffix in [b"".as_slice(), b"publisher:\n- opaque\n- metadata\n"] {
            let original = [LEGACY, suffix].concat();
            let base = serde_yaml::from_slice(&original).unwrap();
            let bytes = encode_lock(Some(base), Scope::Project, std::slice::from_ref(&plugin))
                .unwrap()
                .unwrap();
            let promoted: Value = serde_yaml::from_slice(&bytes).unwrap();
            assert_eq!(promoted["schema_version"], 2);
            let state = &promoted["plugins"][0]["agents"]["claude"];
            for field in ["actual_scope", "native_id", "ownership", "verified"] {
                assert_eq!(state.get(field), Some(&Value::Null));
            }
            assert_eq!(
                decode_plugins(&promoted).unwrap(),
                std::slice::from_ref(&plugin)
            );
            let demoted = encode_lock(Some(promoted), Scope::Project, &[]).unwrap();
            assert_eq!(demoted.unwrap(), original);
        }
    }

    #[test]
    fn global_lock_replacement_and_final_deletion_are_scope_local() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let scope = home.path().join(".skm");
        fs::create_dir(&scope).unwrap();
        fs::write(project.path().join(LOCKFILE_NAME), LEGACY).unwrap();
        let bytes = encode_lock(None, Scope::User, &[plugin(Scope::User)])
            .unwrap()
            .unwrap();
        let lock: Value = serde_yaml::from_slice(&bytes).unwrap();
        assert_eq!(lock["schema_version"], 2);
        assert_eq!(lock["kind"], "skills");
        assert_eq!(lock.as_mapping().unwrap().len(), 3);

        let _guard = acquire_scope_lock(&scope).unwrap();
        write_lock(&scope, None, Some(&bytes)).unwrap();
        let mut with_metadata = lock;
        with_metadata["publisher"] = "opaque".into();
        let updated = encode_lock(Some(with_metadata), Scope::User, &[plugin(Scope::User)])
            .unwrap()
            .unwrap();
        write_lock(&scope, Some(&bytes), Some(&updated)).unwrap();
        assert_eq!(fs::read(scope.join(LOCKFILE_NAME)).unwrap(), updated);
        let desired = encode_lock(None, Scope::User, &[]).unwrap();
        write_lock(&scope, Some(&updated), desired.as_deref()).unwrap();
        write_lock(&scope, None, None).unwrap();
        assert!(!scope.join(LOCKFILE_NAME).exists());
        assert_eq!(
            fs::read(project.path().join(LOCKFILE_NAME)).unwrap(),
            LEGACY
        );
    }

    #[test]
    fn failed_repin_preserves_the_previous_verified_release() {
        let mut plugin = plugin(Scope::Project);
        let state = plugin.agents.get_mut("claude").unwrap();
        state.actual_scope = Some(Scope::Project);
        state.native_id = Some("toolkit@registry".into());
        state.ownership = Some(Ownership::SkmOwned);
        state.verified = Some(VerifiedInstallation {
            release: plugin.release.clone(),
            actual_scope: Scope::Project,
            native_id: "toolkit@registry".into(),
            ownership: Ownership::SkmOwned,
        });
        plugin.release.version = "2.0.0".into();
        plugin.release.source.path = "plugins/workspace/toolkit/v2.0.0".into();
        plugin.release.source.r#ref = "plugin/workspace/toolkit/v2.0.0".into();
        plugin.release.resolved_sha = "b".repeat(40);
        plugin.release.provided_skills.clear();

        let base = serde_yaml::from_slice(LEGACY).unwrap();
        let bytes = encode_lock(Some(base), Scope::Project, std::slice::from_ref(&plugin))
            .unwrap()
            .unwrap();
        let lock = serde_yaml::from_slice(&bytes).unwrap();
        assert_eq!(decode_plugins(&lock).unwrap(), [plugin.clone()]);
        let state = plugin.agents.get_mut("claude").unwrap();
        state.status = Status::Installed;
        assert!(validate_plugins(&[plugin]).is_err());
    }

    #[test]
    fn rejects_invalid_scope_identity_sha_and_duplicate_targets() {
        let original = plugin(Scope::Project);
        assert!(validate_scope(Scope::User, std::slice::from_ref(&original)).is_err());
        assert!(validate_plugins(&[original.clone(), original.clone()]).is_err());
        let mut changed = original.clone();
        changed.release.id = "another".into();
        assert!(validate_plugins(&[changed]).is_err());
        let mut changed = original.clone();
        changed.release.resolved_sha = "branch".into();
        assert!(validate_plugins(&[changed]).is_err());
        let mut changed = original;
        changed
            .release
            .provided_skills
            .push("workspace/write-spec".into());
        assert!(validate_plugins(&[changed]).is_err());
    }

    fn journal() -> RecoveryJournal {
        RecoveryJournal {
            scope: Scope::Project,
            manifest: b"name: example\r\n".to_vec(),
            previous_lock: Some(LEGACY.to_vec()),
            links: BTreeMap::from([
                (".agents/skills/first".into(), Some("../old".into())),
                (".agents/skills/second".into(), None),
            ]),
            native: BTreeMap::from([("workspace/toolkit:claude".into(), Value::Null)]),
        }
    }

    #[test]
    fn journal_preserves_exact_snapshots_and_refuses_overwrite() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let _guard = acquire_scope_lock(root).unwrap();
        assert!(read_journal(root).unwrap().is_none());
        let journal = journal();
        write_journal(root, &journal).unwrap();
        let prior = fs::read(root.join(JOURNAL)).unwrap();
        assert_eq!(read_journal(root).unwrap(), Some(journal));
        assert!(require_no_journal(root).is_err());
        let mut other = self::journal();
        other.manifest.clear();
        assert!(write_journal(root, &other).is_err());
        assert_eq!(fs::read(root.join(JOURNAL)).unwrap(), prior);
        clear_journal(root).unwrap();
        clear_journal(root).unwrap();
        require_no_journal(root).unwrap();
    }

    #[test]
    fn stale_snapshot_prevents_replacement_or_deletion() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let lock = root.join(LOCKFILE_NAME);
        let current = [LEGACY, b"publisher: retained\n"].concat();
        fs::write(&lock, &current).unwrap();
        for result in [
            write_lock(root, None, Some(LEGACY)),
            write_lock(root, Some(LEGACY), None),
        ] {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("changed after planning"));
            assert_eq!(fs::read(&lock).unwrap(), current);
        }
        assert!(write_lock(root, Some(&current), Some(b"schema_version: 99")).is_err());
        assert_eq!(fs::read(&lock).unwrap(), current);
    }

    #[test]
    fn scope_lock_serializes_only_its_own_scope() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let guard = acquire_scope_lock(first.path()).unwrap();
        let _other = acquire_scope_lock(second.path()).unwrap();
        let contention = acquire_scope_lock(first.path()).unwrap_err().to_string();
        assert!(contention.contains("Another plugin writer"));
        drop(guard);
        assert!(first.path().join(SCOPE_LOCK).is_file());
        acquire_scope_lock(first.path()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_directories_at_transaction_paths() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let backing = root.join("backing");
        fs::write(&backing, LEGACY).unwrap();
        for name in [JOURNAL, SCOPE_LOCK, LOCKFILE_NAME] {
            let path = root.join(name);
            symlink(&backing, &path).unwrap();
            for directory in [false, true] {
                match name {
                    JOURNAL => {
                        assert!(read_journal(root).is_err());
                        assert!(write_journal(root, &journal()).is_err());
                        assert!(clear_journal(root).is_err());
                    }
                    SCOPE_LOCK => assert!(acquire_scope_lock(root).is_err()),
                    _ => assert!(write_lock(root, Some(LEGACY), None).is_err()),
                }
                if directory {
                    assert!(path.is_dir());
                } else {
                    assert_eq!(fs::read_link(&path).unwrap(), backing);
                    assert_eq!(fs::read(&backing).unwrap(), LEGACY);
                    fs::remove_file(&path).unwrap();
                    fs::create_dir(&path).unwrap();
                }
            }
        }
    }
}
