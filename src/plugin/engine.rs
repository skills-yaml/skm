use super::adapters::{self, Agent, Capability, NativeInstallation, Route};
use super::delivery::{self, DeliveryGroup, PluginTarget};
use super::lock::{
    self, AgentState, Ownership, PluginLock, RecoveryJournal, Release, Scope, Status,
    VerifiedInstallation,
};
use super::runner::{NativeRunner, SystemRunner};
use crate::config::{supports_plugins, PluginSpec, SkillsConfig};
use crate::installer::{self, LegacyLockKind, LOCKFILE_NAME};
use crate::linker::{self, ResolvedEntry};
use crate::registry::plugin::{self as registry, VerifiedPluginRelease};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Records = BTreeMap<PluginTarget, (Release, AgentState)>;
type Links = BTreeMap<PathBuf, Option<PathBuf>>;

pub(crate) struct Context<'a> {
    pub(crate) root: &'a Path,
    pub(crate) scope: Scope,
    pub(crate) config: &'a SkillsConfig,
    pub(crate) entries: &'a [ResolvedEntry],
    pub(crate) managed: &'a BTreeMap<PathBuf, PathBuf>,
    pub(crate) base_lock: Option<&'a Value>,
}

#[derive(Serialize)]
pub(crate) struct TargetResult {
    pub(crate) plugin: String,
    pub(crate) version: String,
    pub(crate) agent: String,
    pub(crate) requested_scope: Scope,
    pub(crate) actual_scope: Option<Scope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ownership: Option<Ownership>,
    pub(crate) status: Status,
    pub(crate) reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) retained_version: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Report {
    pub(crate) plugins: Vec<TargetResult>,
    pub(crate) pending_recovery: bool,
}

impl Report {
    pub(crate) fn incomplete(&self) -> bool {
        self.pending_recovery
            || self
                .plugins
                .iter()
                .any(|target| target.status != Status::Installed)
    }
}

impl TargetResult {
    fn new(target: &PluginTarget, version: &str, scope: Scope, state: Option<&AgentState>) -> Self {
        Self {
            plugin: target.plugin.clone(),
            version: version.into(),
            agent: target.agent.clone(),
            requested_scope: scope,
            actual_scope: state.and_then(|state| state.actual_scope),
            ownership: state.and_then(|state| state.ownership),
            status: state.map_or(Status::Failed, |state| state.status),
            reason: state.map_or_else(
                || "No matching plugin lock record".into(),
                |state| state.reason.clone(),
            ),
            retained_version: state
                .and_then(|state| state.verified.as_ref())
                .map(|record| &record.release.version)
                .filter(|retained| retained.as_str() != version)
                .cloned(),
        }
    }

    fn fail(&mut self, status: Status, reason: impl ToString) {
        self.status = status;
        self.reason = reason.to_string();
    }
}

pub(crate) fn can_install(config: &SkillsConfig, scope: Scope) -> Result<bool> {
    for (target, _) in declarations(config)? {
        if unavailable(Agent::parse(&target.agent)?, scope).is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn install(context: &Context<'_>, preview: bool) -> Result<Report> {
    // Capability-only failures require neither a writable scope lock nor registry inputs.
    let no_write = preview
        || (lock::read_journal(context.root)?.is_none()
            && snapshot(context)?.records.is_empty()
            && !can_install(context.config, context.scope)?);
    let _guard = if no_write {
        None
    } else {
        Some(lock::acquire_scope_lock(context.root)?)
    };
    reconcile(context, &BTreeSet::new(), no_write, prepare)
}

// The caller holds the scope lock through reconciliation and the manifest edit.
pub(crate) fn remove(
    context: &Context<'_>,
    targets: &BTreeSet<PluginTarget>,
    preview: bool,
) -> Result<Report> {
    if targets.is_empty() {
        return Ok(Report {
            plugins: Vec::new(),
            pending_recovery: false,
        });
    }
    reconcile(context, targets, preview, prepare)
}

pub(crate) fn check(context: &Context<'_>) -> Result<Report> {
    inspect(context, true)
}

pub(crate) fn list(context: &Context<'_>) -> Result<Report> {
    inspect(context, false)
}

pub(crate) fn recover(context: &Context<'_>) -> Result<Report> {
    let _guard = lock::acquire_scope_lock(context.root)?;
    if let Some(journal) = lock::read_journal(context.root)? {
        recover_locked(context, &journal)
            .map_err(|error| format!("Pending plugin recovery journal: {error}"))?;
    }
    list(context)
}

struct Snapshot {
    manifest: Vec<u8>,
    lock: Option<Vec<u8>>,
    base: Option<Value>,
    records: Records,
}

fn snapshot(context: &Context<'_>) -> Result<Snapshot> {
    let manifest = read_manifest(context.root)?;
    let config: SkillsConfig = serde_yaml::from_slice(&manifest)?;
    config.validate_plugins()?;
    for skill in &config.skills {
        skill.validate_kind()?;
    }
    if serde_yaml::to_value(&config)? != serde_yaml::to_value(context.config)? {
        return Err("skills.yaml changed after resolution; retry".into());
    }
    if config.toolkit.is_some() {
        return Err("Plugin delivery requires a skills-only manifest".into());
    }
    let bytes = read_lock(context.root)?;
    let (base, records) = decode(bytes.as_deref(), context.scope)?;
    Ok(Snapshot {
        manifest,
        lock: bytes,
        base,
        records,
    })
}

fn read_manifest(root: &Path) -> Result<Vec<u8>> {
    installer::read_regular_optional(&root.join("skills.yaml"))?
        .ok_or_else(|| "skills.yaml file not found".into())
}

fn read_lock(root: &Path) -> Result<Option<Vec<u8>>> {
    installer::read_regular_optional(&root.join(LOCKFILE_NAME))
}

fn decode(bytes: Option<&[u8]>, scope: Scope) -> Result<(Option<Value>, Records)> {
    let Some(bytes) = bytes else {
        return Ok((None, Records::new()));
    };
    let base = installer::parse_lock(bytes, LegacyLockKind::Skills)?;
    if scope == Scope::User
        && (base.get("plugins").is_none()
            || base.as_mapping().is_none_or(|fields| {
                fields
                    .keys()
                    .any(|key| !matches!(key.as_str(), Some("schema_version" | "kind" | "plugins")))
            }))
    {
        return Err("User skills.lock.yaml must contain only plugin state".into());
    }
    let mut records = Records::new();
    if base.get("plugins").is_some() {
        let plugins = lock::decode_plugins(&base)?;
        lock::validate_scope(scope, &plugins)?;
        for plugin in plugins {
            let name = plugin_name(&plugin.release);
            for (agent, state) in plugin.agents {
                records.insert(
                    PluginTarget {
                        plugin: name.clone(),
                        agent,
                    },
                    (plugin.release.clone(), state),
                );
            }
        }
    }
    Ok((Some(base), records))
}

fn encode(
    context: &Context<'_>,
    snapshot: &Snapshot,
    records: &Records,
) -> Result<Option<Vec<u8>>> {
    if *records == snapshot.records && context.base_lock.is_none() {
        return Ok(snapshot.lock.clone());
    }
    let mut base = snapshot.base.clone().or_else(|| context.base_lock.cloned());
    if let (Some(base), Some(refresh)) = (&mut base, context.base_lock) {
        let fields = base.as_mapping_mut().ok_or("Expected a lock mapping")?;
        for key in ["project", "agents", "skills", "outputs", "bundles"] {
            if let Some(value) = refresh.get(key) {
                fields.insert(key.into(), value.clone());
            } else {
                fields.remove(key);
            }
        }
    }
    let mut plugins: Vec<PluginLock> = Vec::new();
    for (target, (release, state)) in records {
        if let Some(plugin) = plugins.iter_mut().find(|plugin| plugin.release == *release) {
            plugin.agents.insert(target.agent.clone(), state.clone());
        } else {
            plugins.push(PluginLock {
                release: release.clone(),
                agents: BTreeMap::from([(target.agent.clone(), state.clone())]),
            });
        }
    }
    let desired = lock::encode_lock(base, context.scope, &plugins)?;
    decode(desired.as_deref(), context.scope)?;
    Ok(desired)
}

fn plugin_name(release: &Release) -> String {
    format!("{}/{}", release.namespace, release.id)
}

fn bare_skill_id(id: &str) -> &str {
    id.split_once('/').expect("validated namespaced skill ID").1
}

fn declarations(config: &SkillsConfig) -> Result<Vec<(PluginTarget, &PluginSpec)>> {
    let mut targets = Vec::new();
    for pin in &config.plugins {
        let namespace = pin.validate_pin()?;
        for agent in pin
            .agents
            .as_deref()
            .unwrap_or(&config.agents)
            .iter()
            .filter(|agent| supports_plugins(agent))
        {
            targets.push((
                PluginTarget {
                    plugin: format!("{namespace}/{}", pin.name),
                    agent: agent.clone(),
                },
                pin,
            ));
        }
    }
    Ok(targets)
}

fn ordered_targets<'a>(
    context: &'a Context<'_>,
    records: &Records,
    removed: &BTreeSet<PluginTarget>,
) -> Result<Vec<(PluginTarget, Option<&'a PluginSpec>)>> {
    let mut targets: Vec<_> = declarations(context.config)?
        .into_iter()
        .filter(|(target, _)| removed.is_empty() || removed.contains(target))
        .map(|(target, pin)| (target, removed.is_empty().then_some(pin)))
        .collect();
    let declared: BTreeSet<_> = targets.iter().map(|(target, _)| target.clone()).collect();
    targets.extend(
        records
            .keys()
            .filter(|target| {
                !declared.contains(*target) && (removed.is_empty() || removed.contains(*target))
            })
            .cloned()
            .map(|target| (target, None)),
    );
    if targets.is_empty() && !context.config.plugins.is_empty() {
        return Err("Plugin install requires at least one plugin-capable agent".into());
    }
    Ok(targets)
}

fn to_pin(release: &Release) -> PluginSpec {
    PluginSpec {
        name: release.name.clone(),
        version: release.version.clone(),
        source: release.source.clone(),
        agents: None,
    }
}

fn verify_pin(pin: &PluginSpec, pins: &BTreeMap<String, String>) -> Result<VerifiedPluginRelease> {
    let mut config = SkillsConfig::default_init("plugin verification");
    config.plugins = vec![PluginSpec {
        agents: None,
        ..pin.clone()
    }];
    registry::verify_releases_with_pins(&config, pins)?
        .pop()
        .ok_or_else(|| "Registry returned no verified plugin release".into())
}

fn verify_release(release: &Release) -> Result<VerifiedPluginRelease> {
    let pins = BTreeMap::from([(
        format!("plugin:{}@{}", plugin_name(release), release.version),
        release.resolved_sha.clone(),
    )]);
    let package = verify_pin(&to_pin(release), &pins)?;
    adapters::validate_package(release, &package)?;
    Ok(package)
}

fn recorded_pins(records: &Records) -> Result<BTreeMap<String, String>> {
    let mut pins = BTreeMap::new();
    for (release, state) in records.values() {
        for release in
            std::iter::once(release).chain(state.verified.iter().map(|record| &record.release))
        {
            let coordinate = format!("plugin:{}@{}", plugin_name(release), release.version);
            if pins
                .insert(coordinate.clone(), release.resolved_sha.clone())
                .is_some_and(|sha| sha != release.resolved_sha)
            {
                return Err(format!("Conflicting recorded pins for {coordinate}").into());
            }
        }
    }
    Ok(pins)
}

fn unavailable(agent: Agent, scope: Scope) -> Option<(Status, &'static str)> {
    agent.scope_decision(scope).or_else(|| {
        (!adapters::QUALIFIED
            .iter()
            .any(|capability| capability.agent == agent && capability.scope == scope))
        .then_some((
            Status::Failed,
            "Native installation for this agent and scope is awaiting qualification.",
        ))
    })
}

fn qualified(context: &Context<'_>, agent: Agent) -> Result<(SystemRunner, Capability)> {
    if let Some((_, reason)) = unavailable(agent, context.scope) {
        return Err(reason.into());
    }
    let mut runner = SystemRunner::resolve(agent.binary(), context.root, None, None)?;
    let capability =
        adapters::qualified_operation(&mut runner, agent, context.scope, adapters::QUALIFIED)?;
    Ok((runner, capability))
}

fn inspect(context: &Context<'_>, verify: bool) -> Result<Report> {
    let pending_recovery = lock::read_journal(context.root)?.is_some();
    let snapshot = snapshot(context)?;
    recorded_pins(&snapshot.records)?;
    let mut plugins = Vec::new();
    for (target, pin) in ordered_targets(context, &snapshot.records, &BTreeSet::new())? {
        let record = snapshot.records.get(&target);
        let version = pin
            .map(|pin| pin.version.as_str())
            .or_else(|| record.map(|(release, _)| release.version.as_str()))
            .expect("declared or locked target");
        let mut result = TargetResult::new(
            &target,
            version,
            context.scope,
            record.map(|(_, state)| state),
        );
        match (pin, record) {
            (None, _) => result.fail(Status::Failed, "Locked target is no longer declared"),
            (Some(pin), Some((release, _)))
                if to_pin(release).ne(&PluginSpec {
                    agents: None,
                    ..pin.clone()
                }) =>
            {
                result.fail(
                    Status::Failed,
                    "The declared pin differs from the plugin lock",
                )
            }
            (Some(_), Some((_, state))) if verify && state.status == Status::Installed => {
                let verified = state.verified.as_ref().expect("validated installed record");
                let check = (|| {
                    let agent = Agent::parse(&target.agent)?;
                    let (mut runner, _) = qualified(context, agent)?;
                    let package = verify_release(&verified.release)?;
                    adapters::check(&mut runner, agent, verified, &package)
                })();
                if let Err(error) = check {
                    result.fail(Status::Failed, error);
                }
            }
            (Some(_), None) => {
                if let Some((status, reason)) =
                    unavailable(Agent::parse(&target.agent)?, context.scope)
                {
                    if verify {
                        result.fail(status, format!("No matching plugin lock record. {reason}"));
                    } else {
                        result.fail(status, reason);
                    }
                }
            }
            _ => {}
        }
        plugins.push(result);
    }
    Ok(Report {
        plugins,
        pending_recovery,
    })
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    installation: VerifiedInstallation,
    digest: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeRecord {
    agent: String,
    before: Option<NativeInstallation>,
    previous: Option<Evidence>,
    after: Option<Evidence>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryPlan {
    desired_lock: Option<Vec<u8>>,
    links: Links,
    native: Vec<NativeRecord>,
}

struct NativeChange<R> {
    runner: R,
    capability: Capability,
    record: NativeRecord,
    package: Option<VerifiedPluginRelease>,
    removed: bool,
    created: bool,
    install_attempted: bool,
}

impl<R: NativeRunner> NativeChange<R> {
    fn read(&mut self) -> Result<Option<NativeInstallation>> {
        let release = &self
            .record
            .after
            .as_ref()
            .or(self.record.previous.as_ref())
            .ok_or("Missing native recovery release")?
            .installation
            .release;
        adapters::read_native(&mut self.runner, self.capability, release)
    }

    fn require_before(&mut self) -> Result<()> {
        if self.read()? != self.record.before {
            return Err("Native plugin changed after planning".into());
        }
        Ok(())
    }

    fn require_after(&mut self) -> Result<()> {
        let live = self.read()?;
        verify_live(live.as_ref(), self.record.after.as_ref())
    }

    fn apply(&mut self) -> Result<()> {
        self.require_before()?;
        if verify_live(self.record.before.as_ref(), self.record.after.as_ref()).is_ok() {
            return Ok(());
        }
        if let Some(previous) = &self.record.previous {
            if self.record.before.is_some() {
                uninstall(&mut self.runner, self.capability, previous)?;
                self.removed = true;
            }
        }
        if let Some(after) = &self.record.after {
            let package = self
                .package
                .as_ref()
                .ok_or("Missing verified plugin package")?;
            self.install_attempted = true;
            self.created = install_verified(&mut self.runner, self.capability, after, package)?;
            if !self.created {
                return Err(
                    "Plugin appeared during native installation; ownership is uncertain".into(),
                );
            }
        }
        Ok(())
    }

    fn compensate(
        &mut self,
        restore: impl FnOnce(&mut R, Capability, &Evidence) -> Result<()>,
    ) -> Result<()> {
        let live = self.read()?;
        if live == self.record.before {
            return Ok(());
        }
        if let Some(live) = live {
            let after = self
                .record
                .after
                .as_ref()
                .filter(|_| self.created)
                .ok_or("Cannot prove this transaction created the native installation")?;
            verify_live(Some(&live), Some(after))?;
            uninstall(&mut self.runner, self.capability, after)?;
        }
        if self.record.before.is_some() {
            let previous = self
                .record
                .previous
                .as_ref()
                .filter(|_| self.removed && self.capability.can_restore)
                .ok_or("Cannot prove or restore the removed native installation")?;
            restore(&mut self.runner, self.capability, previous)?;
        }
        self.require_before()
    }
}

fn verify_live(live: Option<&NativeInstallation>, evidence: Option<&Evidence>) -> Result<()> {
    match (live, evidence) {
        (None, None) => Ok(()),
        (Some(live), Some(expected)) if live.native_id == expected.installation.native_id => {
            adapters::verify_native(
                live,
                &expected.installation.release,
                expected.installation.actual_scope,
                &expected.digest,
            )
        }
        _ => Err("Native plugin presence or identity differs from the transaction".into()),
    }
}

fn uninstall(
    runner: &mut impl NativeRunner,
    capability: Capability,
    evidence: &Evidence,
) -> Result<()> {
    adapters::uninstall_with_capabilities(
        runner,
        capability.agent,
        &evidence.installation,
        true,
        &[capability],
        || Ok(evidence.digest.as_str()),
    )
}

fn registers_marketplace(capability: Capability) -> bool {
    capability.route == Route::Marketplace
        && matches!(
            capability.agent,
            Agent::Claude | Agent::Codex | Agent::Copilot
        )
}

fn install_verified(
    runner: &mut impl NativeRunner,
    capability: Capability,
    evidence: &Evidence,
    package: &VerifiedPluginRelease,
) -> Result<bool> {
    let expected = &evidence.installation;
    adapters::validate_package(&expected.release, package)?;
    let export = (capability.route == Route::Directory)
        .then(|| adapters::export_package(package))
        .transpose()?;
    let path = export.as_ref().map(|dir| dir.path().join("package"));
    let installed = adapters::install_qualified(
        runner,
        capability,
        &expected.release,
        &package.content_digest,
        path.as_deref(),
        None,
    )?
    .ok_or(adapters::TERMINAL_REQUIRED)?;
    Ok(installed == *expected)
}

struct Work<R> {
    result: TargetResult,
    requested: Option<Release>,
    change: Option<NativeChange<R>>,
}

fn prepare(
    context: &Context<'_>,
    target: &PluginTarget,
    pin: Option<&PluginSpec>,
    records: &Records,
    pins: &BTreeMap<String, String>,
) -> Result<Work<SystemRunner>> {
    let locked = records.get(target);
    let version = pin
        .map(|pin| pin.version.as_str())
        .or_else(|| locked.map(|(release, _)| release.version.as_str()));
    let mut work = Work {
        result: TargetResult::new(
            target,
            version.unwrap_or_default(),
            context.scope,
            locked.map(|(_, state)| state),
        ),
        requested: None,
        change: None,
    };
    let previous = locked.and_then(|(_, state)| state.verified.as_ref());
    if pin.is_none() && previous.is_none() {
        work.result
            .fail(Status::Installed, "No verified installation to remove");
        return Ok(work);
    }
    let agent = Agent::parse(&target.agent)?;
    if let Some((status, reason)) = unavailable(agent, context.scope) {
        work.result.fail(status, reason);
        return Ok(work);
    }

    let change = (|| {
        let package = pin.map(|pin| verify_pin(pin, pins)).transpose()?;
        work.requested = pin.zip(package.as_ref()).map(|(pin, package)| Release {
            namespace: package.namespace.clone(),
            id: package.id.clone(),
            name: pin.name.clone(),
            version: package.version.clone(),
            source: pin.source.clone(),
            resolved_sha: package.commit_sha.clone(),
            provided_skills: adapters::namespaced_skill_ids(
                &package.namespace,
                &package.provided_skills,
            ),
        });
        let (runner, capability) = qualified(context, agent)?;
        let shared = previous.is_some_and(|previous| {
            records.iter().any(|(other, (_, state))| {
                other != target
                    && other.agent == target.agent
                    && state.verified.as_ref().is_some_and(|record| {
                        record.actual_scope == previous.actual_scope
                            && record.native_id == previous.native_id
                    })
            })
        });
        prepare_native(
            runner,
            capability,
            target,
            previous,
            work.requested.as_ref(),
            package,
            shared,
            |release| Ok(verify_release(release)?.content_digest),
        )
    })();
    match change {
        Ok(change) => {
            work.result.fail(
                Status::Installed,
                if pin.is_some() {
                    "Native delivery ready"
                } else {
                    "Ready to remove plugin reference"
                },
            );
            work.change = Some(change);
        }
        Err(error) => {
            let reason = error.to_string();
            let status = if reason == adapters::TERMINAL_REQUIRED {
                Status::ManualActionRequired
            } else {
                Status::Failed
            };
            work.result.fail(status, reason);
        }
    }
    Ok(work)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Inject recorded digest verification for unit tests"
)]
fn prepare_native<R: NativeRunner>(
    mut runner: R,
    capability: Capability,
    target: &PluginTarget,
    previous: Option<&VerifiedInstallation>,
    requested: Option<&Release>,
    package: Option<VerifiedPluginRelease>,
    shared: bool,
    verified_digest: impl FnOnce(&Release) -> Result<String>,
) -> Result<NativeChange<R>> {
    let release = requested
        .or(previous.map(|record| &record.release))
        .ok_or("Missing plugin release")?;
    let id = adapters::native_id(capability, release)?;
    if previous
        .is_some_and(|record| record.native_id != id || record.actual_scope != capability.scope)
    {
        return Err("Recorded native identity or scope differs from the qualified route".into());
    }
    let before = adapters::read_native(&mut runner, capability, release)?;
    let repin = requested
        .zip(previous)
        .is_some_and(|(requested, previous)| *requested != previous.release);
    let previous = previous
        .map(|installation| {
            let digest = if before.is_none() {
                String::new()
            } else if let Some(package) = package
                .as_ref()
                .filter(|_| requested == Some(&installation.release))
            {
                package.content_digest.clone()
            } else {
                verified_digest(&installation.release)?
            };
            Ok::<_, Box<dyn std::error::Error>>(Evidence {
                installation: installation.clone(),
                digest,
            })
        })
        .transpose()?;
    if before.is_some() && previous.is_some() {
        verify_live(before.as_ref(), previous.as_ref())?;
    }

    let after = if let Some(package) = &package {
        if repin
            && (before.is_none()
                || shared
                || previous
                    .as_ref()
                    .is_some_and(|evidence| evidence.installation.ownership != Ownership::SkmOwned))
        {
            return Err("Repinning requires matching, exclusive SKM ownership".into());
        }
        let ownership = if before.is_none() || repin {
            Ownership::SkmOwned
        } else {
            previous.as_ref().map_or(Ownership::External, |evidence| {
                evidence.installation.ownership
            })
        };
        Some(Evidence {
            installation: VerifiedInstallation {
                release: release.clone(),
                native_id: id,
                actual_scope: capability.scope,
                ownership,
            },
            digest: package.content_digest.clone(),
        })
    } else {
        previous
            .as_ref()
            .filter(|evidence| {
                before.is_some()
                    && (shared || evidence.installation.ownership == Ownership::External)
            })
            .cloned()
    };

    let changes_native = verify_live(before.as_ref(), after.as_ref()).is_err();
    if changes_native {
        if before.is_some() && previous.is_none() {
            return Err("Conflicting external native installation".into());
        }
        if before.is_some() && !capability.can_restore {
            return Err("Native removal or repin requires qualified restoration support".into());
        }
        if capability.requires_terminal && !runner.is_terminal() {
            return Err(adapters::TERMINAL_REQUIRED.into());
        }
    }

    Ok(NativeChange {
        runner,
        capability,
        record: NativeRecord {
            agent: target.agent.clone(),
            before,
            previous,
            after,
        },
        package,
        removed: false,
        created: false,
        install_attempted: false,
    })
}

fn reconcile<R: NativeRunner>(
    context: &Context<'_>,
    removed: &BTreeSet<PluginTarget>,
    preview: bool,
    mut prepare: impl FnMut(
        &Context<'_>,
        &PluginTarget,
        Option<&PluginSpec>,
        &Records,
        &BTreeMap<String, String>,
    ) -> Result<Work<R>>,
) -> Result<Report> {
    let pending = lock::read_journal(context.root)?;
    if let Some(journal) = &pending {
        if !preview {
            recover_locked(context, journal)
                .map_err(|error| format!("Pending plugin recovery journal: {error}"))?;
        }
    }
    let mut snapshot = snapshot(context)?;
    let mut pins = recorded_pins(&snapshot.records)?;
    let targets = ordered_targets(context, &snapshot.records, removed)?;
    let mut work = BTreeMap::new();
    for (target, pin) in &targets {
        let mut item = prepare(context, target, *pin, &snapshot.records, &pins)?;
        if item.result.version.is_empty() {
            if let Some((_, pin)) = declarations(context.config)?
                .into_iter()
                .find(|(declared, _)| declared == target)
            {
                item.result.version.clone_from(&pin.version);
            }
        }
        if let Some(release) = &item.requested {
            pins.insert(
                format!("plugin:{}@{}", target.plugin, release.version),
                release.resolved_sha.clone(),
            );
        }
        work.insert(target.clone(), item);
    }
    if snapshot.records.is_empty() && work.values().all(|item| item.requested.is_none()) {
        let mut plugins: Vec<_> = targets
            .into_iter()
            .map(|(target, _)| work.remove(&target).expect("reported target").result)
            .collect();
        if !preview && !removed.is_empty() {
            require_files(context.root, &snapshot.manifest, &snapshot.lock)?;
            for target in &mut plugins {
                target.fail(Status::Installed, "Plugin reference removed");
            }
        }
        return Ok(Report {
            plugins,
            pending_recovery: preview && pending.is_some(),
        });
    }

    let requested = work
        .iter()
        .map(|(target, item)| {
            (
                target.clone(),
                item.requested
                    .iter()
                    .flat_map(|release| &release.provided_skills)
                    .map(|id| bare_skill_id(id).to_owned())
                    .collect(),
            )
        })
        .collect();
    let previous = snapshot
        .records
        .iter()
        .filter_map(|(target, (_, state))| {
            state.verified.as_ref().map(|evidence| {
                (
                    target.clone(),
                    evidence
                        .release
                        .provided_skills
                        .iter()
                        .map(|id| bare_skill_id(id).to_owned())
                        .collect(),
                )
            })
        })
        .collect();
    let groups = delivery::plan_delivery(
        context.entries,
        &context.config.agents,
        context.root,
        context.scope == Scope::User,
        &requested,
        &previous,
        context.managed,
    )?;
    let root = delivery_root(context)?;
    let mut plans = Vec::new();
    for group in groups {
        if group
            .targets
            .iter()
            .any(|target| !work.contains_key(target))
        {
            for target in &group.targets {
                if let Some(item) = work.get_mut(target) {
                    item.result.fail(
                        Status::Failed,
                        "Plugin target shares delivery with another declaration",
                    );
                }
            }
            continue;
        }
        for target in &group.targets {
            let item = work.get_mut(target).expect("planned target");
            if let Some(change) = item.change.as_ref().filter(|_| item.requested.is_none()) {
                if preserved_delivery_conflicts(context, &change.record)? {
                    item.result.fail(
                        Status::Failed,
                        "Preserved native installation conflicts with required skill links",
                    );
                }
            }
        }
        if group
            .targets
            .iter()
            .any(|target| work[target].result.status != Status::Installed)
        {
            for target in &group.targets {
                let item = work.get_mut(target).expect("planned target");
                if item.result.status == Status::Installed {
                    item.result
                        .fail(Status::Failed, "A connected plugin target is incomplete");
                }
            }
        }
        let (before, after) = if group
            .targets
            .iter()
            .all(|target| work[target].result.status == Status::Installed)
        {
            plan_links(context, &root, &group, &previous)?
        } else {
            (Links::new(), Links::new())
        };
        plans.push((group, before, after));
    }

    let mut pending_recovery = pending.is_some() && preview;
    if !preview {
        for (group, before, after) in plans {
            if pending_recovery {
                for target in &group.targets {
                    work.get_mut(target).expect("planned target").result.fail(
                        Status::Failed,
                        "Pending plugin recovery blocks further changes",
                    );
                }
                continue;
            }

            let mut records = snapshot.records.clone();
            let mut changes = Vec::new();
            if group
                .targets
                .iter()
                .all(|target| work[target].result.status == Status::Installed)
            {
                for target in &group.targets {
                    let item = work.get_mut(target).expect("planned target");
                    if let Some(release) = &item.requested {
                        let installed = &item
                            .change
                            .as_ref()
                            .and_then(|change| change.record.after.as_ref())
                            .expect("verified requested target")
                            .installation;
                        records.insert(
                            target.clone(),
                            (
                                release.clone(),
                                agent_state(
                                    context.scope,
                                    Some(installed.clone()),
                                    Status::Installed,
                                    String::new(),
                                ),
                            ),
                        );
                    } else {
                        records.remove(target);
                    }
                    changes.extend(item.change.take());
                }
                // Recovery of a native removal validates the ordinary fields
                // against the pre-change lock. Refresh them outside that journal.
                let transaction_context = Context {
                    base_lock: context
                        .base_lock
                        .filter(|_| changes.is_empty() || snapshot.base.is_none()),
                    ..*context
                };
                let desired = encode(&transaction_context, &snapshot, &records)?;
                if let Err(error) = transact(
                    context,
                    &snapshot,
                    &root,
                    before,
                    after,
                    desired.clone(),
                    &mut changes,
                ) {
                    pending_recovery = lock::read_journal(context.root)?.is_some();
                    for target in &group.targets {
                        work.get_mut(target)
                            .expect("planned target")
                            .result
                            .fail(Status::Failed, &error);
                    }
                } else {
                    snapshot.lock = desired;
                    snapshot.records = records;
                    for target in &group.targets {
                        let item = work.get_mut(target).expect("planned target");
                        let state = snapshot.records.get(target).map(|(_, state)| state);
                        if let Some(state) = state {
                            item.result = TargetResult::new(
                                target,
                                &item.result.version,
                                context.scope,
                                Some(state),
                            );
                        } else {
                            let preserved = changes.iter().any(|change| {
                                change.record.agent == target.agent
                                    && change.record.after.as_ref().is_some_and(|after| {
                                        plugin_name(&after.installation.release) == target.plugin
                                    })
                            });
                            let reason = match (preserved, item.result.ownership) {
                                (true, Some(Ownership::External)) => {
                                    "Plugin reference removed. External installation preserved"
                                }
                                (true, Some(Ownership::SkmOwned)) => {
                                    "Plugin reference removed. Shared installation preserved"
                                }
                                _ => "Plugin reference removed",
                            };
                            item.result.fail(Status::Installed, reason);
                        }
                    }
                    continue;
                }
            }

            if !pending_recovery {
                // A failed request may update its status, keeping any previously verified installation.
                let mut records = snapshot.records.clone();
                for target in &group.targets {
                    let item = &work[target];
                    let previous = snapshot.records.get(target);
                    if let Some(release) = item
                        .requested
                        .as_ref()
                        .or_else(|| previous.map(|(release, _)| release))
                    {
                        let verified = previous.and_then(|(_, state)| state.verified.clone());
                        records.insert(
                            target.clone(),
                            (
                                release.clone(),
                                agent_state(
                                    context.scope,
                                    verified,
                                    item.result.status,
                                    item.result.reason.clone(),
                                ),
                            ),
                        );
                    }
                }
                let desired = encode(context, &snapshot, &records)?;
                if desired != snapshot.lock {
                    require_files(context.root, &snapshot.manifest, &snapshot.lock)?;
                    lock::write_lock(context.root, snapshot.lock.as_deref(), desired.as_deref())?;
                    snapshot.lock = desired;
                    snapshot.records = records;
                }
            }
        }
    }

    let plugins = targets
        .into_iter()
        .map(|(target, _)| work.remove(&target).expect("reported target").result)
        .collect();
    Ok(Report {
        plugins,
        pending_recovery,
    })
}

fn agent_state(
    scope: Scope,
    verified: Option<VerifiedInstallation>,
    status: Status,
    reason: String,
) -> AgentState {
    AgentState {
        requested_scope: scope,
        actual_scope: verified.as_ref().map(|record| record.actual_scope),
        native_id: verified.as_ref().map(|record| record.native_id.clone()),
        ownership: verified.as_ref().map(|record| record.ownership),
        verified,
        status,
        reason,
    }
}

fn preserved_delivery_conflicts(context: &Context<'_>, record: &NativeRecord) -> Result<bool> {
    let Some(after) = &record.after else {
        return Ok(false);
    };
    let global = context.scope == Scope::User;
    let active = linker::resolve_agent_skill_targets(&context.config.agents, context.root, global)?;
    let native = linker::resolve_agent_skill_targets(
        std::slice::from_ref(&record.agent),
        context.root,
        global,
    )?;
    Ok(active
        .iter()
        .any(|active| native.iter().any(|native| native.path == active.path))
        && linker::linkable_entries(context.entries)
            .iter()
            .any(|skill| {
                let id = Path::new(&skill.name)
                    .file_name()
                    .and_then(|name| name.to_str());
                after
                    .installation
                    .release
                    .provided_skills
                    .iter()
                    .any(|provided| Some(bare_skill_id(provided)) == id)
            }))
}

fn delivery_root(context: &Context<'_>) -> Result<PathBuf> {
    if context.scope == Scope::User {
        Ok(dirs::home_dir()
            .ok_or("Could not determine home directory")?
            .canonicalize()?)
    } else {
        Ok(context.root.canonicalize()?)
    }
}

fn link_at(root: &Path, path: &Path) -> Result<Option<PathBuf>> {
    if !path
        .strip_prefix(root)?
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("Invalid recovery link path".into());
    }
    installer::validate_parent(root, path)?;
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Ok(Some(fs::read_link(path)?)),
        Ok(_) => Err(format!("Unmanaged skill destination: {}", path.display()).into()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn managed_source<'a>(
    context: &'a Context<'_>,
    root: &Path,
    path: &Path,
) -> Result<Option<&'a PathBuf>> {
    let lexical_root = if context.scope == Scope::User {
        dirs::home_dir().ok_or("Could not determine home directory")?
    } else {
        context.root.to_owned()
    };
    Ok(context.managed.get(path).or_else(|| {
        path.strip_prefix(root)
            .ok()
            .and_then(|relative| context.managed.get(&lexical_root.join(relative)))
    }))
}

fn skill_source(context: &Context<'_>, skill: &crate::config::SkillSpec) -> Result<PathBuf> {
    let source = linker::resolve_skill_source_dir(skill, context.root)?;
    if !source.is_dir() || !source.join("SKILL.md").is_file() {
        return Err(format!("Skill '{}' source or SKILL.md is missing", skill.name).into());
    }
    Ok(source.canonicalize()?)
}

fn plan_links(
    context: &Context<'_>,
    root: &Path,
    group: &DeliveryGroup,
    previous: &BTreeMap<PluginTarget, BTreeSet<String>>,
) -> Result<(Links, Links)> {
    let mut before = Links::new();
    let mut after = Links::new();
    for claim in &group.suppress {
        let original = link_at(root, &claim.path)?;
        if original.is_some() {
            let source = managed_source(context, root, &claim.path)?
                .ok_or("Missing managed skill link evidence")?;
            if !linker::symlink_points_to(&claim.path, source)? {
                return Err("Skill link no longer matches the managed source".into());
            }
        }
        before.insert(claim.path.clone(), original);
        after.insert(claim.path.clone(), None);
    }
    for claim in &group.restore {
        require_link(root, &claim.path, &None)?;
        before.insert(claim.path.clone(), None);
        after.insert(
            claim.path.clone(),
            Some(skill_source(context, &claim.skill)?),
        );
    }
    // Delivery planning omits restorations where the required link already
    // exists. Include those links in the transaction's drift checks.
    let required = skill_destinations(context, root, &context.config.agents)?;
    for target in &group.targets {
        let Some(provided) = previous.get(target) else {
            continue;
        };
        for path in
            skill_destinations(context, root, std::slice::from_ref(&target.agent))?.into_keys()
        {
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|id| provided.contains(id))
                && required.contains_key(&path)
                && !before.contains_key(&path)
            {
                let original = link_at(root, &path)?;
                let source = managed_source(context, root, &path)?
                    .ok_or("Missing managed skill link evidence")?;
                if original.is_none() || !linker::symlink_points_to(&path, source)? {
                    return Err(format!(
                        "Required skill link changed after planning: {}",
                        path.display()
                    )
                    .into());
                }
                before.insert(path.clone(), original.clone());
                after.insert(path, original);
            }
        }
    }
    Ok((before, after))
}

fn require_link(root: &Path, path: &Path, expected: &Option<PathBuf>) -> Result<()> {
    if link_at(root, path)? != *expected {
        return Err(format!("Skill link changed after planning: {}", path.display()).into());
    }
    Ok(())
}

fn set_link(root: &Path, path: &Path, old: &Option<PathBuf>, new: &Option<PathBuf>) -> Result<()> {
    require_link(root, path, old)?;
    if old != new {
        match (old, new) {
            (Some(_), None) => installer::remove_symlink(path)?,
            (None, Some(source)) => {
                let parent = path.parent().ok_or("Invalid skill link parent")?;
                fs::create_dir_all(parent)?;
                require_link(root, path, old)?;
                linker::symlink_dir(source, path)?;
            }
            _ => return Err("Unexpected link replacement in plugin transaction".into()),
        }
    }
    Ok(())
}

fn require_files(root: &Path, manifest: &[u8], expected_lock: &Option<Vec<u8>>) -> Result<()> {
    if !fs::symlink_metadata(root)?.is_dir()
        || read_manifest(root)? != manifest
        || read_lock(root)? != *expected_lock
    {
        return Err("skills.yaml or skills.lock.yaml changed after planning; retry".into());
    }
    Ok(())
}

fn restore_native(
    runner: &mut impl NativeRunner,
    capability: Capability,
    evidence: &Evidence,
) -> Result<()> {
    let package = verify_release(&evidence.installation.release)?;
    if !install_verified(runner, capability, evidence, &package)? {
        return Err("Could not restore verified SKM ownership".into());
    }
    Ok(())
}

fn transact<R: NativeRunner>(
    context: &Context<'_>,
    snapshot: &Snapshot,
    root: &Path,
    before: Links,
    after: Links,
    desired: Option<Vec<u8>>,
    changes: &mut [NativeChange<R>],
) -> Result<()> {
    require_files(context.root, &snapshot.manifest, &snapshot.lock)?;
    for (path, expected) in &before {
        require_link(root, path, expected)?;
    }
    for change in changes.iter_mut() {
        change.require_before()?;
    }
    if before == after
        && desired == snapshot.lock
        && changes.iter().all(|change| {
            verify_live(change.record.before.as_ref(), change.record.after.as_ref()).is_ok()
        })
    {
        return Ok(());
    }

    let plan = RecoveryPlan {
        desired_lock: desired,
        links: after,
        native: changes.iter().map(|change| change.record.clone()).collect(),
    };
    let journal = RecoveryJournal {
        scope: context.scope,
        manifest: snapshot.manifest.clone(),
        previous_lock: snapshot.lock.clone(),
        links: before,
        native: BTreeMap::from([("plan".into(), serde_yaml::to_value(&plan)?)]),
    };
    lock::write_journal(context.root, &journal)?;
    let mut switched = Vec::new();
    let result = (|| {
        require_files(context.root, &journal.manifest, &journal.previous_lock)?;
        for (path, expected) in &journal.links {
            require_link(root, path, expected)?;
        }
        for change in changes.iter_mut() {
            change.apply()?;
        }
        for change in changes.iter_mut() {
            change.require_after()?;
        }
        require_files(context.root, &journal.manifest, &journal.previous_lock)?;
        for (path, original) in &journal.links {
            set_link(root, path, original, &plan.links[path])?;
            if *original != plan.links[path] {
                switched.push(path);
            }
        }
        require_final(root, &plan.links, changes)?;
        require_files(context.root, &journal.manifest, &journal.previous_lock)?;
        lock::write_lock(
            context.root,
            journal.previous_lock.as_deref(),
            plan.desired_lock.as_deref(),
        )
    })();

    if let Err(error) = result {
        let actual = read_lock(context.root)?;
        if actual != journal.previous_lock {
            // The replacement can succeed even when a later directory sync fails.
            return Err(format!("{error}; pending recovery must verify the live lock").into());
        }
        let compensation = (|| {
            for path in switched.into_iter().rev() {
                set_link(root, path, &plan.links[path], &journal.links[path])?;
            }
            for change in changes.iter_mut().rev() {
                change.compensate(restore_native)?;
            }
            for (path, original) in &journal.links {
                require_link(root, path, original)?;
            }
            if changes
                .iter()
                .any(|change| change.install_attempted && registers_marketplace(change.capability))
            {
                return Err(
                    "Cannot verify marketplace registration after interrupted installation".into(),
                );
            }
            lock::clear_journal(context.root)
        })();
        return match compensation {
            Ok(()) => Err(error),
            Err(compensation) => {
                Err(format!("{error}; pending plugin recovery: {compensation}").into())
            }
        };
    }
    lock::clear_journal(context.root)
}

fn require_final(
    root: &Path,
    links: &Links,
    changes: &mut [NativeChange<impl NativeRunner>],
) -> Result<()> {
    for change in changes {
        change.require_after()?;
    }
    for (path, target) in links {
        require_link(root, path, target)?;
    }
    Ok(())
}

fn recover_locked(context: &Context<'_>, journal: &RecoveryJournal) -> Result<()> {
    if journal.scope != context.scope || journal.native.len() != 1 {
        return Err("Invalid plugin recovery journal scope or format".into());
    }
    let plan: RecoveryPlan = serde_yaml::from_value(
        journal
            .native
            .get("plan")
            .ok_or("Missing plugin recovery plan")?
            .clone(),
    )?;
    let (_, old_records) = decode(journal.previous_lock.as_deref(), context.scope)?;
    let (_, new_records) = decode(plan.desired_lock.as_deref(), context.scope)?;
    let snapshot = snapshot(context)?;
    let actual = &snapshot.lock;
    if *actual != journal.previous_lock && *actual != plan.desired_lock {
        return Err(
            "Lock changed during plugin recovery; preserving the live lock and journal".into(),
        );
    }
    let root = delivery_root(context)?;
    validate_recovery_links(context, &root, journal, &plan)?;
    let mut before = true;
    let mut after = true;
    let mut removals_only = true;
    let mut registration_uncertain = false;
    let mut changes = Vec::new();
    for record in &plan.native {
        validate_recovery_native(context.scope, record, &old_records, &new_records)?;
        let agent = Agent::parse(&record.agent)?;
        let release = &record
            .after
            .as_ref()
            .or(record.previous.as_ref())
            .ok_or("Missing recovery release")?
            .installation
            .release;
        let (runner, capability) = qualified(context, agent).map_err(|error| {
            format!(
                "Pending plugin recovery for {} on {}: {error}",
                plugin_name(release),
                record.agent
            )
        })?;
        let mut change = NativeChange {
            runner,
            capability,
            record: record.clone(),
            package: None,
            removed: false,
            created: false,
            install_attempted: false,
        };
        let live = change.read()?;
        registration_uncertain |= registers_marketplace(capability)
            && record.after.is_some()
            && verify_live(record.before.as_ref(), record.after.as_ref()).is_err();
        changes.push(change);
        before &= live == record.before;
        after &= verify_live(live.as_ref(), record.after.as_ref()).is_ok();
        removals_only &= record.after.is_none()
            || verify_live(record.before.as_ref(), record.after.as_ref()).is_ok();
    }

    let links_complete =
        plan.links
            .iter()
            .try_fold(true, |complete, (path, target)| -> Result<bool> {
                Ok(link_at(&root, path)? == *target && complete)
            })?;
    if *actual == plan.desired_lock && after && links_complete {
        require_files(context.root, &snapshot.manifest, actual)?;
        return lock::clear_journal(context.root);
    }
    if *actual != journal.previous_lock {
        return Err("Committed plugin delivery no longer matches the recovery journal".into());
    }
    if before && !registration_uncertain {
        require_files(context.root, &snapshot.manifest, actual)?;
        recover_links(&root, &plan.links, &journal.links)?;
        require_files(context.root, &snapshot.manifest, actual)?;
    } else if after
        && removals_only
        && old_records
            .iter()
            .filter(|(target, _)| new_records.contains_key(*target))
            .eq(new_records.iter())
        && encode(context, &snapshot, &new_records)? == plan.desired_lock
        && old_records.iter().all(|(target, (_, old))| {
            new_records.contains_key(target)
                || old.verified.as_ref().is_none_or(|verified| {
                    plan.native.iter().any(|record| {
                        record.agent == target.agent
                            && record
                                .previous
                                .as_ref()
                                .is_some_and(|evidence| &evidence.installation == verified)
                    })
                })
        })
    {
        // An observed absence can finish a removal without attributing an install
        // or repeating the native command.
        require_files(context.root, &journal.manifest, &journal.previous_lock)?;
        recover_links(&root, &journal.links, &plan.links)?;
        require_final(&root, &plan.links, &mut changes)?;
        require_files(context.root, &journal.manifest, &journal.previous_lock)?;
        lock::write_lock(
            context.root,
            journal.previous_lock.as_deref(),
            plan.desired_lock.as_deref(),
        )?;
    } else {
        let agents: Vec<_> = plan
            .native
            .iter()
            .map(|record| record.agent.as_str())
            .collect();
        return Err(format!(
            "Pending recovery for {} has unproven native changes; the journal is retained",
            agents.join(", ")
        )
        .into());
    }
    lock::clear_journal(context.root)
}

fn validate_recovery_native(
    scope: Scope,
    record: &NativeRecord,
    old: &Records,
    new: &Records,
) -> Result<()> {
    let matches_record = |records: &Records, evidence: &Evidence| {
        let target = PluginTarget {
            plugin: plugin_name(&evidence.installation.release),
            agent: record.agent.clone(),
        };
        evidence.installation.actual_scope == scope
            && records
                .get(&target)
                .and_then(|(_, state)| state.verified.as_ref())
                == Some(&evidence.installation)
    };
    if record
        .previous
        .as_ref()
        .is_some_and(|evidence| !matches_record(old, evidence))
        || record.after.as_ref().is_some_and(|evidence| {
            !matches_record(new, evidence)
                && !record.previous.as_ref().is_some_and(|previous| {
                    previous.installation == evidence.installation
                        && previous.digest == evidence.digest
                })
        })
    {
        return Err("Recovery native evidence differs from the recorded lock state".into());
    }
    if let Some(before) = &record.before {
        verify_live(
            Some(before),
            record.previous.as_ref().or(record.after.as_ref()),
        )?;
    }
    Ok(())
}

fn skill_destinations(
    context: &Context<'_>,
    root: &Path,
    agents: &[String],
) -> Result<BTreeMap<PathBuf, crate::config::SkillSpec>> {
    let global = context.scope == Scope::User;
    let lexical = if global {
        dirs::home_dir().ok_or("Could not determine home directory")?
    } else {
        context.root.to_owned()
    };
    let agents = linker::resolve_agent_skill_targets(agents, context.root, global)?;
    let mut allowed = BTreeMap::new();
    for agent in agents {
        for skill in linker::linkable_entries(context.entries) {
            let path = linker::get_skill_target_path(&agent.path, &skill.name)?;
            allowed.insert(root.join(path.strip_prefix(&lexical)?), skill);
        }
    }
    Ok(allowed)
}

fn validate_recovery_links(
    context: &Context<'_>,
    root: &Path,
    journal: &RecoveryJournal,
    plan: &RecoveryPlan,
) -> Result<()> {
    if journal.links.keys().ne(plan.links.keys()) {
        return Err("Recovery link destinations differ from the original snapshot".into());
    }
    if plan.links.is_empty() {
        return Ok(());
    }
    let allowed = skill_destinations(context, root, &context.config.agents)?;
    for (path, original) in &journal.links {
        let skill = allowed
            .get(path)
            .ok_or("Recovery link is outside the resolved skill destinations")?;
        let desired = &plan.links[path];
        let live = link_at(root, path)?;
        if live != *original && live != *desired {
            return Err(format!("Recovery link changed: {}", path.display()).into());
        }
        match (original, desired) {
            (Some(source), target) if target.is_none() || Some(source) == target.as_ref() => {
                let parent = path.parent().ok_or("Invalid recovery link parent")?;
                let expected = managed_source(context, root, path)?
                    .ok_or("Recovery lacks managed link ownership evidence")?;
                if parent.join(source).canonicalize()? != expected.canonicalize()? {
                    return Err("Recovery link source differs from the managed source".into());
                }
            }
            (None, Some(source)) if *source == skill_source(context, skill)? => {}
            (None, None) => {}
            _ => return Err("Invalid link change in plugin recovery journal".into()),
        }
    }
    Ok(())
}

fn recover_links(root: &Path, from: &Links, to: &Links) -> Result<()> {
    for (path, expected) in to {
        if link_at(root, path)? != *expected {
            set_link(root, path, &from[path], expected)?;
        }
    }
    for (path, expected) in to {
        require_link(root, path, expected)?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::plugin::adapters::Route;
    use crate::plugin::runner::{FakeRunner, Invocation};
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    const BASE: &str = "schema_version: 1\nkind: skills\nproject: fixture\nagents: [claude]\nskills: []\noutputs: []\n";
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const DIGEST: &str = "fixture-content";
    const PLUGINS: &str = "
plugins:
- name: toolkit
  version: 1.0.0
  source:
    marketplace: skills-yaml/registry
    path: plugins/workspace/toolkit/v1.0.0
    ref: plugin/workspace/toolkit/v1.0.0
";
    const CLAUDE: Capability = Capability {
        agent: Agent::Claude,
        version: "1.2.3",
        scope: Scope::Project,
        route: Route::Marketplace,
        requires_terminal: true,
        can_restore: true,
    };

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        config: SkillsConfig,
        entries: Vec<ResolvedEntry>,
        managed: BTreeMap<PathBuf, PathBuf>,
    }

    impl Fixture {
        fn new(agents: &str, plugins: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let manifest = format!("name: fixture\nagents: [{agents}]\nskills: [{{name: workspace/sample, path: source}}]\n{plugins}");
            fs::write(root.join("skills.yaml"), &manifest).unwrap();
            fs::write(root.join(LOCKFILE_NAME), BASE).unwrap();
            let config: SkillsConfig = serde_yaml::from_str(&manifest).unwrap();
            let source = root.join("source");
            fs::create_dir(&source).unwrap();
            fs::write(source.join("SKILL.md"), "# Sample").unwrap();
            let path = root.join(".claude/skills/sample");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let entries = vec![ResolvedEntry::Skill(config.skills[0].clone())];
            Self {
                _dir: dir,
                root,
                config,
                entries,
                managed: BTreeMap::from([(path, source)]),
            }
        }

        fn context(&self, scope: Scope) -> Context<'_> {
            Context {
                root: &self.root,
                scope,
                config: &self.config,
                entries: &self.entries,
                managed: &self.managed,
                base_lock: None,
            }
        }

        fn installed_lock(&self, scope: Scope) {
            let context = self.context(scope);
            let mut verified = evidence().installation;
            verified.actual_scope = scope;
            let records = Records::from_iter(self.config.agents.iter().map(|agent| {
                (
                    PluginTarget {
                        plugin: plugin_name(&verified.release),
                        agent: agent.clone(),
                    },
                    (
                        verified.release.clone(),
                        agent_state(
                            scope,
                            Some(verified.clone()),
                            Status::Installed,
                            String::new(),
                        ),
                    ),
                )
            }));
            let snapshot = snapshot(&context).unwrap();
            let desired = encode(&context, &snapshot, &records).unwrap().unwrap();
            fs::write(self.root.join(LOCKFILE_NAME), desired).unwrap();
        }

        fn path(&self) -> PathBuf {
            self.root.join(".claude/skills/sample")
        }
    }

    fn evidence() -> Evidence {
        let config: SkillsConfig = serde_yaml::from_str(&format!("name: test\n{PLUGINS}")).unwrap();
        Evidence {
            installation: VerifiedInstallation {
                release: Release {
                    namespace: "workspace".into(),
                    id: "toolkit".into(),
                    name: "toolkit".into(),
                    version: "1.0.0".into(),
                    source: config.plugins[0].source.clone(),
                    resolved_sha: SHA.into(),
                    provided_skills: adapters::namespaced_skill_ids(
                        "workspace",
                        &["sample".into()],
                    ),
                },
                actual_scope: Scope::Project,
                native_id: "toolkit@registry".into(),
                ownership: Ownership::SkmOwned,
            },
            digest: DIGEST.into(),
        }
    }

    fn output(body: &str, success: bool) -> std::io::Result<Output> {
        Ok(Output {
            status: ExitStatus::from_raw(if success { 0 } else { 1 << 8 }),
            stdout: body.as_bytes().to_vec(),
            stderr: Vec::new(),
        })
    }

    fn native() -> String {
        format!(
            r#"[{{"native_id":"toolkit@registry","enabled":true,"scope":"project","version":"1.0.0","revision":"{SHA}","content_digest":"{DIGEST}"}}]"#
        )
    }

    fn removal(
        responses: impl IntoIterator<Item = std::io::Result<Output>>,
    ) -> NativeChange<FakeRunner> {
        NativeChange {
            runner: FakeRunner {
                terminal: true,
                calls: Vec::new(),
                responses: responses.into_iter().collect(),
            },
            capability: CLAUDE,
            record: NativeRecord {
                agent: "claude".into(),
                before: serde_json::from_str::<Vec<NativeInstallation>>(&native())
                    .unwrap()
                    .pop(),
                previous: Some(evidence()),
                after: None,
            },
            package: None,
            removed: false,
            created: false,
            install_attempted: false,
        }
    }

    impl NativeRunner for &mut FakeRunner {
        fn is_terminal(&self) -> bool {
            (**self).is_terminal()
        }

        fn run(&mut self, args: &[&str], invocation: Invocation) -> std::io::Result<Output> {
            (**self).run(args, invocation)
        }
    }

    #[test]
    fn prepare_native_removal_checks_ownership_and_restoration() {
        let owned = Some(Ownership::SkmOwned);
        let external = Some(Ownership::External);
        let cases = [
            ("external live", external, false, true, true, Ok(true)),
            ("shared live", owned, true, true, true, Ok(true)),
            ("exclusive live", owned, false, true, true, Ok(false)),
            ("owned absent", owned, false, false, true, Ok(false)),
            (
                "missing evidence",
                None,
                false,
                true,
                true,
                Err("Conflicting external"),
            ),
            (
                "cannot restore",
                owned,
                false,
                true,
                false,
                Err("requires qualified restoration support"),
            ),
        ];
        let listing = native();
        for (case, ownership, shared, live, can_restore, expected) in cases {
            let mut evidence = evidence();
            evidence.installation.ownership = ownership.unwrap_or(Ownership::SkmOwned);
            let previous = ownership.map(|_| &evidence.installation);
            let requested = previous.is_none().then_some(&evidence.installation.release);
            let target = PluginTarget {
                plugin: plugin_name(&evidence.installation.release),
                agent: "claude".into(),
            };
            let mut runner = FakeRunner {
                terminal: true,
                responses: [output(if live { &listing } else { "[]" }, true)].into(),
                ..FakeRunner::default()
            };
            let result = prepare_native(
                &mut runner,
                Capability {
                    can_restore,
                    ..CLAUDE
                },
                &target,
                previous,
                requested,
                None,
                shared,
                |release| {
                    assert_eq!(*release, evidence.installation.release, "{case}");
                    Ok(evidence.digest.clone())
                },
            );
            match (result, expected) {
                (Ok(change), Ok(preserve)) => {
                    assert_eq!(change.record.before.is_some(), live, "{case}");
                    assert_eq!(
                        change
                            .record
                            .after
                            .map(|after| (after.installation, after.digest)),
                        preserve.then_some((evidence.installation, evidence.digest)),
                        "{case}"
                    );
                }
                (Err(error), Err(reason)) => {
                    assert!(error.to_string().contains(reason), "{case}: {error}");
                }
                (Err(error), Ok(_)) => panic!("{case}: {error}"),
                (Ok(_), Err(reason)) => panic!("{case}: expected {reason}"),
            }
            assert!(
                matches!(runner.calls.as_slice(), [(_, Invocation::Captured)]),
                "{case}"
            );
        }
    }

    #[test]
    fn incomplete_connected_group_keeps_verified_removals_for_retry() {
        let fixture = Fixture::new("codex, antigravity", "");
        let context = fixture.context(Scope::Project);
        fixture.installed_lock(context.scope);
        let verified = evidence().installation;
        let listing = format!(r#"{{"installed":{}}}"#, native());
        let mut runner = FakeRunner {
            terminal: true,
            responses: [output(&listing, true)].into(),
            ..FakeRunner::default()
        };
        let mut ready_runner = Some(&mut runner);
        let report = reconcile(
            &context,
            &BTreeSet::new(),
            false,
            |context, target, pin, records, _| {
                assert!(pin.is_none());
                let (release, state) = &records[target];
                let mut result =
                    TargetResult::new(target, &release.version, context.scope, Some(state));
                let change = if target.agent == "codex" {
                    Some(prepare_native(
                        ready_runner.take().unwrap(),
                        Capability {
                            agent: Agent::Codex,
                            ..CLAUDE
                        },
                        target,
                        state.verified.as_ref(),
                        None,
                        None,
                        false,
                        |_| Ok(DIGEST.into()),
                    )?)
                } else {
                    result.fail(Status::Failed, "Native removal blocked");
                    None
                };
                Ok(Work {
                    result,
                    requested: None,
                    change,
                })
            },
        )
        .unwrap();

        assert!(matches!(
            runner.calls.as_slice(),
            [(_, Invocation::Captured)]
        ));
        assert!(report.incomplete());
        assert!(!report.pending_recovery);
        assert_eq!(report.plugins.len(), 2);
        let persisted = snapshot(&context).unwrap().records;
        assert_eq!(persisted.len(), 2);
        for result in report.plugins {
            let reason = if result.agent == "codex" {
                "A connected plugin target is incomplete"
            } else {
                "Native removal blocked"
            };
            assert_eq!(result.status, Status::Failed);
            assert_eq!(result.reason, reason);
            let target = PluginTarget {
                plugin: result.plugin,
                agent: result.agent,
            };
            let (release, state) = &persisted[&target];
            assert_eq!(release.provided_skills, ["workspace/sample"]);
            assert_eq!(release, &verified.release);
            assert_eq!(state.status, Status::Failed);
            assert_eq!(state.reason, reason);
            assert_eq!(state.verified.as_ref(), Some(&verified));
        }
        assert!(
            link_at(context.root, &context.root.join(".agents/skills/sample"))
                .unwrap()
                .is_none()
        );
        assert!(lock::read_journal(context.root).unwrap().is_none());
    }

    #[test]
    fn previews_and_inspection_keep_scope_order_without_writes() {
        let fixture = Fixture::new("cursor, codex, claude", PLUGINS);
        for scope in [Scope::Project, Scope::User] {
            let context = fixture.context(scope);
            let expected_lock = if scope == Scope::User {
                fs::remove_file(context.root.join(LOCKFILE_NAME)).unwrap();
                None
            } else {
                Some(BASE.as_bytes())
            };
            let report = install(&context, true).unwrap();
            assert!(report.incomplete());
            assert_eq!(
                report
                    .plugins
                    .iter()
                    .map(|target| target.agent.as_str())
                    .collect::<Vec<_>>(),
                ["cursor", "codex", "claude"]
            );
            let expected = if scope == Scope::Project {
                Status::RequiresGlobal
            } else {
                Status::ManualActionRequired
            };
            assert_eq!(report.plugins[0].status, expected);
            assert!(check(&context).unwrap().incomplete());
            assert!(list(&context).unwrap().incomplete());
            assert_eq!(read_lock(context.root).unwrap().as_deref(), expected_lock);
            assert!(!context.root.join("skills.lock.yaml.lock").exists());
            assert!(lock::read_journal(context.root).unwrap().is_none());
        }
    }

    #[test]
    fn read_only_inspection_reports_pending_recovery_and_retained_version() {
        let fixture = Fixture::new("claude", &PLUGINS.replace("1.0.0", "2.0.0"));
        let context = fixture.context(Scope::Project);
        fixture.installed_lock(context.scope);
        let snapshot = snapshot(&context).unwrap();
        lock::write_journal(
            context.root,
            &RecoveryJournal {
                scope: context.scope,
                manifest: snapshot.manifest,
                previous_lock: snapshot.lock.clone(),
                links: Links::new(),
                native: BTreeMap::new(),
            },
        )
        .unwrap();
        let path = context.root.join("skills.lock.yaml.recovery");
        let before = fs::read(&path).unwrap();
        assert!(check(&context).unwrap().pending_recovery);
        let list = list(&context).unwrap();
        assert!(list.incomplete());
        assert_eq!(list.plugins[0].retained_version.as_deref(), Some("1.0.0"));
        assert_eq!(fs::read(path).unwrap(), before);
        assert_eq!(read_lock(context.root).unwrap(), snapshot.lock);
        assert!(!context.root.join("skills.lock.yaml.lock").exists());
    }

    #[test]
    fn deleted_last_target_restores_link_and_project_lock() {
        let fixture = Fixture::new("claude", "");
        let context = fixture.context(Scope::Project);
        fixture.installed_lock(context.scope);
        let snapshot = snapshot(&context).unwrap();
        let desired = encode(&context, &snapshot, &Records::new()).unwrap();
        let before = Links::from([(fixture.path(), None)]);
        let after = Links::from([(fixture.path(), Some(fixture.root.join("source")))]);
        let mut changes = [removal([
            output(&native(), true),
            output(&native(), true),
            output("Claude Code 1.2.3\n", true),
            output(&native(), true),
            output("", true),
            output("[]", true),
            output("[]", true),
            output("[]", true),
        ])];
        transact(
            &context,
            &snapshot,
            context.root,
            before,
            after,
            desired,
            &mut changes,
        )
        .unwrap();
        assert_eq!(
            fs::read_link(fixture.path()).unwrap(),
            fixture.root.join("source")
        );
        let restored: Value =
            serde_yaml::from_slice(&read_lock(context.root).unwrap().unwrap()).unwrap();
        assert_eq!(restored, serde_yaml::from_str::<Value>(BASE).unwrap());
        assert!(lock::read_journal(context.root).unwrap().is_none());
        assert_eq!(
            changes[0]
                .runner
                .calls
                .iter()
                .filter(|(_, invocation)| *invocation == Invocation::Interactive)
                .count(),
            1
        );
    }

    #[test]
    fn failed_native_uninstall_preserves_working_links_and_lock() {
        let fixture = Fixture::new("claude", "");
        let context = fixture.context(Scope::Project);
        fixture.installed_lock(context.scope);
        let snapshot = snapshot(&context).unwrap();
        let raw = PathBuf::from("../../source");
        linker::symlink_dir(&raw, &fixture.path()).unwrap();
        let before = Links::from([(fixture.path(), Some(raw.clone()))]);
        let after = Links::from([(fixture.path(), None)]);
        let mut changes = [removal([
            output(&native(), true),
            output(&native(), true),
            output("Claude Code 1.2.3\n", true),
            output(&native(), true),
            output("", false),
            output(&native(), true),
        ])];
        let desired = encode(&context, &snapshot, &Records::new()).unwrap();
        assert!(transact(
            &context,
            &snapshot,
            context.root,
            before,
            after,
            desired,
            &mut changes
        )
        .is_err());
        assert_eq!(fs::read_link(fixture.path()).unwrap(), raw);
        assert_eq!(read_lock(context.root).unwrap(), snapshot.lock);
        assert!(lock::read_journal(context.root).unwrap().is_none());
    }

    #[test]
    fn stale_link_blocks_native_commands() {
        let fixture = Fixture::new("claude", "");
        let context = fixture.context(Scope::Project);
        let snapshot = snapshot(&context).unwrap();
        linker::symlink_dir(Path::new("external"), &fixture.path()).unwrap();
        let mut changes = [removal([])];
        let links = Links::from([(fixture.path(), None)]);
        assert!(transact(
            &context,
            &snapshot,
            context.root,
            links.clone(),
            links,
            snapshot.lock.clone(),
            &mut changes
        )
        .is_err());
        assert!(changes[0].runner.calls.is_empty());
        assert!(lock::read_journal(context.root).unwrap().is_none());
        assert_eq!(
            fs::read_link(fixture.path()).unwrap(),
            Path::new("external")
        );
    }

    #[test]
    fn stale_lock_blocks_native_commands_and_preserves_other_writer() {
        let fixture = Fixture::new("claude", "");
        let context = fixture.context(Scope::Project);
        fixture.installed_lock(context.scope);
        let snapshot = snapshot(&context).unwrap();
        let desired = encode(&context, &snapshot, &Records::new()).unwrap();
        let other_writer = format!("{BASE}# updated by another writer\n");
        fs::write(context.root.join(LOCKFILE_NAME), &other_writer).unwrap();
        let mut changes = [removal([])];
        let error = transact(
            &context,
            &snapshot,
            context.root,
            Links::new(),
            Links::new(),
            desired,
            &mut changes,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("changed after planning"),
            "{error}"
        );
        assert!(changes[0].runner.calls.is_empty());
        assert!(lock::read_journal(context.root).unwrap().is_none());
        assert_eq!(
            read_lock(context.root).unwrap().as_deref(),
            Some(other_writer.as_bytes())
        );
    }

    #[test]
    fn interrupted_link_switch_restores_exact_relative_target_and_is_idempotent() {
        let fixture = Fixture::new("claude", "");
        let context = fixture.context(Scope::Project);
        let snapshot = snapshot(&context).unwrap();
        let relative = PathBuf::from("../../source");
        let plan = RecoveryPlan {
            desired_lock: None,
            links: Links::from([(fixture.path(), None)]),
            native: Vec::new(),
        };
        lock::write_journal(
            context.root,
            &RecoveryJournal {
                scope: context.scope,
                manifest: snapshot.manifest,
                previous_lock: snapshot.lock.clone(),
                links: Links::from([(fixture.path(), Some(relative.clone()))]),
                native: BTreeMap::from([("plan".into(), serde_yaml::to_value(plan).unwrap())]),
            },
        )
        .unwrap();
        recover(&context).unwrap();
        assert_eq!(fs::read_link(fixture.path()).unwrap(), relative);
        assert_eq!(read_lock(context.root).unwrap(), snapshot.lock);
        assert!(lock::read_journal(context.root).unwrap().is_none());
        recover(&context).unwrap();
        assert_eq!(fs::read_link(fixture.path()).unwrap(), relative);
    }

    #[test]
    fn compensation_removes_a_proven_install() {
        let mut change = removal([
            output(&native(), true),
            output("Claude Code 1.2.3\n", true),
            output(&native(), true),
            output("", true),
            output("[]", true),
            output("[]", true),
        ]);
        change.record.before = None;
        change.record.after = change.record.previous.take();
        change.created = true;
        change
            .compensate(|_, _, _| panic!("Unexpected restore"))
            .unwrap();
        assert!(change.runner.responses.is_empty());
    }

    #[test]
    fn recovery_confirms_commit_without_undoing_delivery() {
        let fixture = Fixture::new("claude", "");
        let context = fixture.context(Scope::Project);
        let snapshot = snapshot(&context).unwrap();
        let source = fixture.root.join("source");
        let plan = RecoveryPlan {
            desired_lock: snapshot.lock.clone(),
            links: Links::from([(fixture.path(), Some(source.clone()))]),
            native: Vec::new(),
        };
        lock::write_journal(
            context.root,
            &RecoveryJournal {
                scope: context.scope,
                manifest: snapshot.manifest,
                previous_lock: snapshot.lock,
                links: Links::from([(fixture.path(), None)]),
                native: BTreeMap::from([("plan".into(), serde_yaml::to_value(plan).unwrap())]),
            },
        )
        .unwrap();
        linker::symlink_dir(&source, &fixture.path()).unwrap();
        recover(&context).unwrap();
        assert!(lock::read_journal(context.root).unwrap().is_none());
        assert_eq!(fs::read_link(fixture.path()).unwrap(), source);
    }

    #[test]
    fn ambiguous_install_is_never_compensated() {
        let mut change = removal([output(&native(), true)]);
        change.record.before = None;
        change.record.after = change.record.previous.take();
        assert!(change
            .compensate(|_, _, _| panic!("Unexpected restore"))
            .unwrap_err()
            .to_string()
            .contains("Cannot prove"));
        assert!(change
            .runner
            .calls
            .iter()
            .all(|(_, invocation)| *invocation == Invocation::Captured));
    }

    #[test]
    fn ambiguous_uninstall_retains_journal_and_blocks_mutation() {
        let fixture = Fixture::new("claude", "");
        let context = fixture.context(Scope::Project);
        fixture.installed_lock(context.scope);
        let snapshot = snapshot(&context).unwrap();
        let desired = encode(&context, &snapshot, &Records::new()).unwrap();
        let mut changes = [removal([
            output(&native(), true),
            output(&native(), true),
            output("Claude Code 1.2.3\n", true),
            output(&native(), true),
            output("", false),
            output("[]", true),
        ])];
        let error = transact(
            &context,
            &snapshot,
            context.root,
            Links::new(),
            Links::new(),
            desired,
            &mut changes,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("Cannot prove or restore"), "{error}");
        let journal = lock::read_journal(context.root).unwrap().unwrap();
        assert!(install(&context, false).is_err());
        assert_eq!(lock::read_journal(context.root).unwrap(), Some(journal));
        assert_eq!(read_lock(context.root).unwrap(), snapshot.lock);
    }

    #[test]
    fn existing_journal_prevents_native_mutation() {
        let fixture = Fixture::new("claude", "");
        let context = fixture.context(Scope::Project);
        fixture.installed_lock(context.scope);
        let snapshot = snapshot(&context).unwrap();
        let desired = encode(&context, &snapshot, &Records::new()).unwrap();
        let journal = RecoveryJournal {
            scope: context.scope,
            manifest: snapshot.manifest.clone(),
            previous_lock: snapshot.lock.clone(),
            links: Links::new(),
            native: BTreeMap::new(),
        };
        lock::write_journal(context.root, &journal).unwrap();
        let mut changes = [removal([output(&native(), true)])];
        assert!(transact(
            &context,
            &snapshot,
            context.root,
            Links::new(),
            Links::new(),
            desired,
            &mut changes
        )
        .is_err());
        assert_eq!(changes[0].runner.calls.len(), 1);
        assert_eq!(changes[0].runner.calls[0].1, Invocation::Captured);
        assert_eq!(lock::read_journal(context.root).unwrap(), Some(journal));
    }

    #[test]
    fn compensation_restores_only_a_proven_removal() {
        let mut change = removal([
            output("[]", true),
            output("[]", true),
            output("", true),
            output("", true),
            output(&native(), true),
            output(&native(), true),
        ]);
        change.removed = true;
        change
            .compensate(|runner, capability, previous| {
                let installation = adapters::install_qualified(
                    runner,
                    capability,
                    &previous.installation.release,
                    &previous.digest,
                    None,
                    None,
                )?;
                assert_eq!(installation, Some(previous.installation.clone()));
                Ok(())
            })
            .unwrap();
        assert!(change.runner.responses.is_empty());
    }

    #[test]
    fn native_postconditions_require_immutable_evidence() {
        for listing in [
            "[]".to_owned(),
            native().replace("\"enabled\":true", "\"enabled\":false"),
            native().replace("\"project\"", "\"user\""),
            native().replace("1.0.0", "2.0.0"),
            native().replace(SHA, &"a".repeat(40)),
            native().replace(DIGEST, "wrong-digest"),
            "invalid-readback".to_owned(),
        ] {
            let mut change = removal([output(&listing, true)]);
            change.record.after = change.record.previous.take();
            assert!(change.require_after().is_err(), "{listing}");
        }
    }

    #[test]
    fn last_user_reference_removes_plugin_only_lock() {
        let fixture = Fixture::new("claude", "");
        let context = fixture.context(Scope::User);
        fs::remove_file(context.root.join(LOCKFILE_NAME)).unwrap();
        fixture.installed_lock(context.scope);
        let snapshot = snapshot(&context).unwrap();
        let desired = encode(&context, &snapshot, &Records::new()).unwrap();
        assert!(desired.is_none());
        let mut changes: [NativeChange<FakeRunner>; 0] = [];
        transact(
            &context,
            &snapshot,
            context.root,
            Links::new(),
            Links::new(),
            desired,
            &mut changes,
        )
        .unwrap();
        assert!(read_lock(context.root).unwrap().is_none());
        assert_eq!(read_manifest(context.root).unwrap(), snapshot.manifest);
    }
}
