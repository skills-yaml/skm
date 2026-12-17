use super::lock::{AgentState, Ownership, Release, Scope, Status, VerifiedInstallation};
use super::runner::{validate_identifier, Invocation, NativeRunner};
use crate::config::valid_plugin_version;
use crate::registry::plugin::VerifiedPluginRelease;
use serde::Deserialize;
use std::path::Path;
use tempfile::TempDir;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Agent {
    Claude,
    Codex,
    Copilot,
    Antigravity,
    GeminiCli,
    Cursor,
}

impl Agent {
    pub(crate) fn parse(id: &str) -> Result<Self> {
        match id {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "copilot" => Ok(Self::Copilot),
            "antigravity" => Ok(Self::Antigravity),
            "gemini-cli" => Ok(Self::GeminiCli),
            "cursor" => Ok(Self::Cursor),
            _ => Err(format!("Unsupported plugin agent '{id}'").into()),
        }
    }

    #[allow(dead_code, reason = "T6 resolves the trusted native executable")]
    pub(crate) fn binary(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Copilot => "copilot",
            Self::Antigravity => "agy",
            Self::GeminiCli => "gemini",
            Self::Cursor => "cursor-agent",
        }
    }

    // Call before resolving or executing a native binary.
    pub(crate) fn scope_decision(self, scope: Scope) -> Option<(Status, &'static str)> {
        if scope == Scope::Project && self != Self::Claude {
            return Some((
                Status::RequiresGlobal,
                "Declare this plugin in ~/.skm/skills.yaml and run `skm install --global`.",
            ));
        }
        if self == Self::Cursor {
            return Some((
                Status::ManualActionRequired,
                "Use Cursor's in-app plugin interface to install the exact declared release from a verified marketplace when a pinned route is available.",
            ));
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code, reason = "Wave 4 supplies native qualification rows")]
pub(super) enum Route {
    Marketplace,
    Directory,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Capability {
    pub(super) agent: Agent,
    pub(super) version: &'static str,
    pub(super) scope: Scope,
    pub(super) route: Route,
    pub(super) requires_terminal: bool,
    pub(super) can_restore: bool,
}

pub(super) const QUALIFIED: &[Capability] = &[];
const REGISTRY: &str = "skills-yaml/registry";
// Candidate native alias used in fixtures. Wave 4 must verify it before qualification.
const MARKETPLACE: &str = "registry";
pub(super) const TERMINAL_REQUIRED: &str = "Native plugin consent requires a terminal. Run `skm install` interactively in the requested scope.";

#[derive(Clone, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct NativeInstallation {
    pub(super) native_id: String,
    enabled: bool,
    scope: Scope,
    version: String,
    revision: Option<String>,
    content_digest: Option<String>,
}

fn probe(runner: &mut impl NativeRunner, agent: Agent) -> Result<String> {
    let product = match agent {
        Agent::Claude => "Claude Code ",
        Agent::Codex => "Codex CLI ",
        Agent::Copilot => "GitHub Copilot CLI ",
        Agent::Antigravity => "Antigravity ",
        Agent::GeminiCli => "Gemini CLI ",
        Agent::Cursor => "Cursor Agent ",
    };
    // These product/version formats are fixture contracts pending native qualification.
    let output = run(runner, &["--version"], Invocation::Captured)?;
    let version = std::str::from_utf8(&output)?
        .trim_end_matches(['\r', '\n'])
        .strip_prefix(product)
        .filter(|version| valid_plugin_version(version))
        .ok_or("Unrecognized native agent product or version output")?;
    Ok(version.to_owned())
}

fn qualify(
    agent: Agent,
    version: &str,
    scope: Scope,
    capabilities: &[Capability],
) -> Result<Capability> {
    capabilities
        .iter()
        .copied()
        .find(|cap| cap.agent == agent && cap.version == version && cap.scope == scope)
        .ok_or_else(|| format!("Native installation for {agent:?} {version} at {scope:?} scope is awaiting qualification").into())
}

fn run(runner: &mut impl NativeRunner, args: &[&str], invocation: Invocation) -> Result<Vec<u8>> {
    let output = runner.run(args, invocation)?;
    if !output.status.success() {
        return Err(format!("Native command failed ({})", output.status).into());
    }
    Ok(output.stdout)
}

pub(super) fn native_id(capability: Capability, release: &Release) -> Result<String> {
    validate_identifier(&release.id)?;
    crate::linker::valid_id(&release.id)?;
    validate_identifier(&release.source.marketplace)?;
    validate_identifier(&release.resolved_sha)?;
    if release.source.marketplace != REGISTRY
        || release.resolved_sha.len() != 40
        || !release
            .resolved_sha
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("Native plugin requires the Registry source and a full commit SHA".into());
    }
    let id = match capability.route {
        Route::Marketplace => {
            validate_identifier(MARKETPLACE)?;
            format!("{}@{MARKETPLACE}", release.id)
        }
        Route::Directory => release.id.clone(),
    };
    validate_identifier(&id)?;
    Ok(id)
}

pub(super) fn read_native(
    runner: &mut impl NativeRunner,
    capability: Capability,
    release: &Release,
) -> Result<Option<NativeInstallation>> {
    let id = native_id(capability, release)?;
    let args: &[&str] = match capability.agent {
        Agent::Claude | Agent::Codex | Agent::Antigravity => &["plugin", "list", "--json"],
        Agent::Copilot => &["plugin", "list"],
        Agent::GeminiCli => &["extensions", "list"],
        Agent::Cursor => return Err("Cursor native readback is awaiting qualification".into()),
    };
    let output = run(runner, args, Invocation::Captured)?;
    let output = std::str::from_utf8(&output)?;
    // Synthetic schemas for the candidate routes. Real vendor output needs a
    // verified parser before a capability can be added to QUALIFIED.
    let installed: Vec<NativeInstallation> = if capability.agent == Agent::Codex {
        #[derive(Deserialize)]
        struct Listing {
            installed: Vec<NativeInstallation>,
        }
        serde_json::from_str::<Listing>(output)?.installed
    } else {
        serde_json::from_str(output)?
    };
    let mut matched = None;
    for native in installed {
        validate_identifier(&native.native_id)?;
        let name = native.native_id.split('@').next().unwrap_or_default();
        if name != release.id {
            continue;
        }
        if native.native_id != id || matched.is_some() {
            return Err("Conflicting or ambiguous native plugin identity".into());
        }
        matched = Some(native);
    }
    Ok(matched)
}

pub(super) fn verify_native(
    native: &NativeInstallation,
    release: &Release,
    scope: Scope,
    digest: &str,
) -> Result<()> {
    if !native.enabled || native.scope != scope || native.version != release.version {
        return Err("Native plugin is disabled or has the wrong scope or version".into());
    }
    if native.revision.is_none() && native.content_digest.is_none() {
        return Err("Native plugin has no immutable release evidence".into());
    }
    if native
        .revision
        .as_deref()
        .is_some_and(|sha| sha != release.resolved_sha)
        || native
            .content_digest
            .as_deref()
            .is_some_and(|actual| actual != digest)
    {
        return Err(
            "Native plugin revision or content digest differs from the verified release".into(),
        );
    }
    Ok(())
}

pub(super) fn namespaced_skill_ids(namespace: &str, ids: &[String]) -> Vec<String> {
    ids.iter().map(|id| format!("{namespace}/{id}")).collect()
}

pub(super) fn validate_package(release: &Release, package: &VerifiedPluginRelease) -> Result<()> {
    if package.namespace != release.namespace
        || package.id != release.id
        || package.version != release.version
        || package.commit_sha != release.resolved_sha
        || namespaced_skill_ids(&package.namespace, &package.provided_skills)
            != release.provided_skills
    {
        return Err("Verified Registry package differs from the requested plugin release".into());
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn export_package(package: &VerifiedPluginRelease) -> Result<TempDir> {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    package.export_to(&directory.path().join("package"))?;
    Ok(directory)
}

#[cfg(not(unix))]
pub(super) fn export_package(_package: &VerifiedPluginRelease) -> Result<TempDir> {
    Err("Verified Registry export is unavailable on this platform".into())
}

/// The caller supplies the trusted runner and serializes access to the native destination.
#[allow(dead_code, reason = "T6 integrates native install transactions")]
pub(crate) fn install(
    runner: &mut impl NativeRunner,
    agent: Agent,
    scope: Scope,
    release: &Release,
    package: &VerifiedPluginRelease,
    previous: Option<&VerifiedInstallation>,
) -> AgentState {
    install_with_capabilities(
        runner,
        agent,
        scope,
        release,
        previous,
        QUALIFIED,
        |route| {
            validate_package(release, package)?;
            let export = (route == Route::Directory)
                .then(|| export_package(package))
                .transpose()?;
            Ok((&package.content_digest, export))
        },
    )
}

fn install_with_capabilities<'a>(
    runner: &mut impl NativeRunner,
    agent: Agent,
    scope: Scope,
    release: &Release,
    previous: Option<&VerifiedInstallation>,
    capabilities: &[Capability],
    prepare_package: impl FnOnce(Route) -> Result<(&'a str, Option<TempDir>)>,
) -> AgentState {
    let mut verified = previous.cloned();
    let (status, reason) = if let Some((status, reason)) = agent.scope_decision(scope) {
        (status, reason.to_owned())
    } else {
        let result = (|| {
            let version = probe(runner, agent)?;
            let capability = qualify(agent, &version, scope, capabilities)?;
            let (digest, directory) = prepare_package(capability.route)?;
            let exported = directory
                .as_ref()
                .map(|directory| directory.path().join("package"));
            install_qualified(
                runner,
                capability,
                release,
                digest,
                exported.as_deref(),
                previous,
            )
        })();
        match result {
            Ok(Some(installation)) => {
                verified = Some(installation);
                (Status::Installed, String::new())
            }
            Ok(None) => (Status::ManualActionRequired, TERMINAL_REQUIRED.into()),
            Err(error) => (Status::Failed, error.to_string()),
        }
    };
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

pub(super) fn install_qualified(
    runner: &mut impl NativeRunner,
    capability: Capability,
    release: &Release,
    digest: &str,
    exported: Option<&Path>,
    previous: Option<&VerifiedInstallation>,
) -> Result<Option<VerifiedInstallation>> {
    let scope = capability.scope;
    let id = native_id(capability, release)?;
    let existing = read_native(runner, capability, release)?;
    if previous.is_some_and(|record| record.release != *release) {
        return Err(if capability.can_restore {
            "Native repin requires transaction preflight and fresh verification of the previous release"
        } else {
            "Native repin requires qualified restoration support"
        }.into());
    }

    let ownership = if let Some(native) = existing {
        verify_native(&native, release, scope, digest)?;
        previous
            .filter(|record| record.actual_scope == scope && record.native_id == id)
            .map_or(Ownership::External, |record| record.ownership)
    } else {
        if capability.requires_terminal && !runner.is_terminal() {
            return Ok(None);
        }
        install_native(runner, capability, release, &id, exported)?;
        let native = read_native(runner, capability, release)?
            .ok_or("Native plugin is missing after installation")?;
        verify_native(&native, release, scope, digest)?;
        Ownership::SkmOwned
    };
    Ok(Some(VerifiedInstallation {
        release: release.clone(),
        actual_scope: scope,
        native_id: id,
        ownership,
    }))
}

fn install_native(
    runner: &mut impl NativeRunner,
    capability: Capability,
    release: &Release,
    id: &str,
    exported: Option<&Path>,
) -> Result<()> {
    let scope = match capability.scope {
        Scope::Project => "project",
        Scope::User => "user",
    };
    let path;
    let target = if capability.route == Route::Directory {
        path = exported
            .ok_or("Verified Registry export is missing")?
            .canonicalize()?;
        path.to_str()
            .ok_or("Verified Registry export path is not UTF-8")?
    } else {
        id
    };
    validate_identifier(target)?;
    let sha = release.resolved_sha.as_str();
    let pinned = format!("{REGISTRY}#{sha}");
    validate_identifier(&pinned)?;
    let (register, install): (Option<&[&str]>, &[&str]) = match (capability.agent, capability.route)
    {
        (Agent::Claude, Route::Marketplace) => (
            Some(&["plugin", "marketplace", "add", &pinned, "--scope", scope]),
            &["plugin", "install", id, "--scope", scope],
        ),
        (Agent::Codex, Route::Marketplace) => (
            Some(&["plugin", "marketplace", "add", REGISTRY, "--ref", sha]),
            &["plugin", "add", id],
        ),
        (Agent::Copilot, Route::Marketplace) => (
            Some(&["plugin", "marketplace", "add", &pinned]),
            &["plugin", "install", id],
        ),
        (Agent::Antigravity, _) => (None, &["plugin", "install", target]),
        (Agent::GeminiCli, Route::Directory) => (None, &["extensions", "install", target]),
        _ => return Err("No candidate native install command for this route".into()),
    };
    if let Some(args) = register {
        run(runner, args, Invocation::Interactive)?;
    }
    run(runner, install, Invocation::Interactive)?;
    Ok(())
}

#[allow(dead_code, reason = "T6 consumes native check and recovery operations")]
pub(crate) fn check(
    runner: &mut impl NativeRunner,
    agent: Agent,
    installed: &VerifiedInstallation,
    package: &VerifiedPluginRelease,
) -> Result<()> {
    let capability = qualified_operation(runner, agent, installed.actual_scope, QUALIFIED)?;
    validate_package(&installed.release, package)?;
    check_qualified(runner, capability, installed, &package.content_digest)
}

pub(super) fn qualified_operation(
    runner: &mut impl NativeRunner,
    agent: Agent,
    scope: Scope,
    capabilities: &[Capability],
) -> Result<Capability> {
    if let Some((_, reason)) = agent.scope_decision(scope) {
        return Err(reason.into());
    }
    qualify(agent, &probe(runner, agent)?, scope, capabilities)
}

fn check_qualified(
    runner: &mut impl NativeRunner,
    capability: Capability,
    installed: &VerifiedInstallation,
    digest: &str,
) -> Result<()> {
    let release = &installed.release;
    let native = read_native(runner, capability, release)?.ok_or("Native plugin is missing")?;
    if installed.native_id != native.native_id || installed.actual_scope != capability.scope {
        return Err("Native plugin does not match the recorded identity or scope".into());
    }
    verify_native(&native, release, installed.actual_scope, digest)
}

/// Remove only a verified installation with an exclusive SKM owner, including during rollback.
#[allow(dead_code, reason = "T6 consumes native check and recovery operations")]
pub(crate) fn uninstall(
    runner: &mut impl NativeRunner,
    agent: Agent,
    installed: &VerifiedInstallation,
    package: &VerifiedPluginRelease,
    last_owner: bool,
) -> Result<()> {
    uninstall_with_capabilities(runner, agent, installed, last_owner, QUALIFIED, || {
        validate_package(&installed.release, package)?;
        Ok(&package.content_digest)
    })
}

pub(super) fn uninstall_with_capabilities<'a>(
    runner: &mut impl NativeRunner,
    agent: Agent,
    installed: &VerifiedInstallation,
    last_owner: bool,
    capabilities: &[Capability],
    digest: impl FnOnce() -> Result<&'a str>,
) -> Result<()> {
    if installed.ownership != Ownership::SkmOwned || !last_owner {
        return Err("Native uninstall requires exclusive verified SKM ownership".into());
    }
    let capability = qualified_operation(runner, agent, installed.actual_scope, capabilities)?;
    check_qualified(runner, capability, installed, digest()?)?;
    if capability.requires_terminal && !runner.is_terminal() {
        return Err("Native plugin removal requires a terminal".into());
    }
    let id = installed.release.id.as_str();
    let native = installed.native_id.as_str();
    let scope = match capability.scope {
        Scope::Project => "project",
        Scope::User => "user",
    };
    let args: &[&str] = match agent {
        Agent::Claude => &[
            "plugin",
            "uninstall",
            native,
            "--scope",
            scope,
            "--keep-data",
        ],
        Agent::Codex => &["plugin", "remove", native],
        Agent::Copilot | Agent::Antigravity => &["plugin", "uninstall", id],
        Agent::GeminiCli => &["extensions", "uninstall", id],
        Agent::Cursor => return Err("Cursor native uninstall is awaiting qualification".into()),
    };
    run(runner, args, Invocation::Interactive)?;
    if read_native(runner, capability, &installed.release)?.is_some() {
        return Err("Native plugin is still present after removal".into());
    }
    Ok(())
}

#[allow(
    dead_code,
    reason = "T6 checks restoration capability before repinning"
)]
pub(crate) fn can_restore(runner: &mut impl NativeRunner, agent: Agent, scope: Scope) -> bool {
    qualified_operation(runner, agent, scope, QUALIFIED)
        .is_ok_and(|capability| capability.can_restore)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PluginSource;
    use crate::plugin::runner::FakeRunner;
    use serde_json::{json, Value};
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    type Call<'a> = (&'a [&'a str], Invocation);

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER_SHA: &str = "abcdef0123456789abcdef0123456789abcdef01";
    const DIGEST: &str = "verified-package-content";
    const CLAUDE: Capability = Capability {
        agent: Agent::Claude,
        version: "1.2.3",
        scope: Scope::Project,
        route: Route::Marketplace,
        requires_terminal: true,
        can_restore: false,
    };
    const CANDIDATES: &[Capability] = &[
        CLAUDE,
        Capability {
            scope: Scope::User,
            ..CLAUDE
        },
        Capability {
            agent: Agent::Codex,
            scope: Scope::User,
            ..CLAUDE
        },
        Capability {
            agent: Agent::Copilot,
            scope: Scope::User,
            ..CLAUDE
        },
        Capability {
            agent: Agent::Antigravity,
            scope: Scope::User,
            ..CLAUDE
        },
        Capability {
            agent: Agent::Antigravity,
            scope: Scope::User,
            route: Route::Directory,
            ..CLAUDE
        },
        Capability {
            agent: Agent::GeminiCli,
            scope: Scope::User,
            route: Route::Directory,
            ..CLAUDE
        },
    ];

    fn release(version: &str, sha: &str) -> Release {
        Release {
            namespace: "workspace".into(),
            id: "toolkit".into(),
            name: "toolkit".into(),
            version: version.into(),
            source: PluginSource {
                marketplace: "skills-yaml/registry".into(),
                path: format!("plugins/workspace/toolkit/v{version}"),
                r#ref: format!("plugin/workspace/toolkit/v{version}"),
            },
            resolved_sha: sha.into(),
            provided_skills: vec!["workspace/workflow".into()],
        }
    }

    fn version(agent: Agent) -> &'static str {
        match agent {
            Agent::Claude => "Claude Code 1.2.3\n",
            Agent::Codex => "Codex CLI 1.2.3\n",
            Agent::Copilot => "GitHub Copilot CLI 1.2.3\n",
            Agent::Antigravity => "Antigravity 1.2.3\n",
            Agent::GeminiCli => "Gemini CLI 1.2.3\n",
            Agent::Cursor => "Cursor Agent 1.2.3\n",
        }
    }

    fn output(stdout: impl AsRef<[u8]>, success: bool) -> Output {
        #[cfg(unix)]
        let failure = 1 << 8;
        #[cfg(windows)]
        let failure = 1;
        Output {
            status: ExitStatus::from_raw(if success { 0 } else { failure }),
            stdout: stdout.as_ref().to_vec(),
            stderr: Vec::new(),
        }
    }

    fn runner(replies: impl IntoIterator<Item = Output>) -> FakeRunner {
        FakeRunner {
            responses: replies.into_iter().map(Ok).collect(),
            terminal: true,
            ..FakeRunner::default()
        }
    }

    fn listing(cap: Capability, entries: Vec<Value>) -> Output {
        let entries = if cap.agent == Agent::Codex {
            json!({"installed": entries, "available": [{"native_id": "toolkit@registry"}]})
        } else {
            json!(entries)
        };
        output(entries.to_string(), true)
    }

    fn native(cap: Capability, release: &Release) -> Value {
        let id = if cap.route == Route::Directory {
            "toolkit"
        } else {
            "toolkit@registry"
        };
        json!({
            "native_id": id,
            "scope": cap.scope,
            "enabled": true,
            "version": release.version,
            "revision": release.resolved_sha,
            "content_digest": DIGEST,
        })
    }

    fn owned(cap: Capability, release: &Release) -> VerifiedInstallation {
        VerifiedInstallation {
            release: release.clone(),
            actual_scope: cap.scope,
            native_id: native(cap, release)["native_id"].as_str().unwrap().into(),
            ownership: Ownership::SkmOwned,
        }
    }

    fn attempt(
        runner: &mut FakeRunner,
        cap: Capability,
        release: &Release,
        previous: Option<&VerifiedInstallation>,
    ) -> AgentState {
        install_with_capabilities(
            runner,
            cap.agent,
            cap.scope,
            release,
            previous,
            &[cap],
            |_| Ok((DIGEST, None)),
        )
    }

    fn assert_calls(runner: &FakeRunner, expected: &[Call<'_>]) {
        assert_eq!(runner.calls.len(), expected.len(), "{:?}", runner.calls);
        for ((args, invocation), (expected_args, expected_invocation)) in
            runner.calls.iter().zip(expected)
        {
            assert_eq!(args, expected_args);
            assert_eq!(invocation, expected_invocation);
            assert!(args.iter().all(
                |arg| !["--consent", "-y", "--yes", "--accept-command"].contains(&arg.as_str())
            ));
        }
        assert!(runner.responses.is_empty());
    }

    use Invocation::{Captured, Interactive};
    const VERSION: (&[&str], Invocation) = (&["--version"], Captured);
    const PLUGINS_JSON: (&[&str], Invocation) = (&["plugin", "list", "--json"], Captured);
    const CLAUDE_INSTALL: (&[&str], Invocation) = (
        &[
            "plugin",
            "install",
            "toolkit@registry",
            "--scope",
            "project",
        ],
        Interactive,
    );
    const CLAUDE_REMOVE: (&[&str], Invocation) = (
        &[
            "plugin",
            "uninstall",
            "toolkit@registry",
            "--scope",
            "project",
            "--keep-data",
        ],
        Interactive,
    );

    #[test]
    fn scope_matrix_covers_all_agents() {
        let release = release("2.0.0", SHA);
        for (name, binary, agent) in [
            ("claude", "claude", Agent::Claude),
            ("codex", "codex", Agent::Codex),
            ("copilot", "copilot", Agent::Copilot),
            ("antigravity", "agy", Agent::Antigravity),
            ("gemini-cli", "gemini", Agent::GeminiCli),
            ("cursor", "cursor-agent", Agent::Cursor),
        ] {
            assert_eq!(Agent::parse(name).unwrap(), agent);
            assert_eq!(agent.binary(), binary);
            for scope in [Scope::Project, Scope::User] {
                let expected = match (agent, scope) {
                    (Agent::Claude, _) => Status::Failed,
                    (_, Scope::Project) => Status::RequiresGlobal,
                    (Agent::Cursor, Scope::User) => Status::ManualActionRequired,
                    _ => Status::Failed,
                };
                let mut runner = if expected == Status::Failed {
                    runner([output(version(agent), true)])
                } else {
                    FakeRunner::default()
                };
                let state = install_with_capabilities(
                    &mut runner,
                    agent,
                    scope,
                    &release,
                    None,
                    QUALIFIED,
                    |_| panic!("scope and qualification must precede package access"),
                );
                assert_eq!(state.status, expected, "{agent:?} {scope:?}");
                assert_eq!(state.requested_scope, scope);
                assert!(state.verified.is_none());
                match expected {
                    Status::Failed => {
                        assert!(state.reason.contains("awaiting qualification"));
                        assert_calls(&runner, &[VERSION]);
                    }
                    Status::RequiresGlobal => {
                        assert!(state.reason.contains("skm install --global"));
                        assert_calls(&runner, &[]);
                    }
                    Status::ManualActionRequired => {
                        assert!(state.reason.contains("Cursor's in-app plugin interface"));
                        assert!(state.reason.contains("exact declared release"));
                        assert_calls(&runner, &[]);
                    }
                    Status::Installed => unreachable!(),
                }
            }
        }
        assert!(Agent::parse("agent").is_err());
    }

    #[test]
    fn qualification_requires_exact_version_agent_and_scope() {
        let caps = &[CLAUDE];
        assert!(qualify(Agent::Claude, "1.2.3", Scope::Project, caps).is_ok());
        assert!(qualify(Agent::Claude, "1.2.4", Scope::Project, caps).is_err());
        assert!(qualify(Agent::Claude, "1.2.3", Scope::User, caps).is_err());
        assert!(qualify(Agent::Codex, "1.2.3", Scope::Project, caps).is_err());
    }

    #[test]
    fn qualified_routes_use_exact_arguments_and_remove_verified_installs() {
        let release = release("2.0.0", SHA);
        let pinned = format!("skills-yaml/registry#{SHA}");
        for &cap in CANDIDATES {
            let scope = if cap.scope == Scope::Project {
                "project"
            } else {
                "user"
            };
            let directory = (cap.route == Route::Directory).then(|| {
                let root = tempfile::tempdir().unwrap();
                std::fs::create_dir(root.path().join("package")).unwrap();
                root
            });
            let export = directory
                .as_ref()
                .map(|root| root.path().join("package").canonicalize().unwrap());
            let path = export.as_deref().and_then(Path::to_str).unwrap_or_default();
            let (read, register, install, remove): (Call<'_>, Option<&[&str]>, &[&str], &[&str]) =
                match (cap.agent, cap.route) {
                    (Agent::Claude, _) => (
                        PLUGINS_JSON,
                        Some(&["plugin", "marketplace", "add", &pinned, "--scope", scope]),
                        &["plugin", "install", "toolkit@registry", "--scope", scope],
                        &[
                            "plugin",
                            "uninstall",
                            "toolkit@registry",
                            "--scope",
                            scope,
                            "--keep-data",
                        ],
                    ),
                    (Agent::Codex, _) => (
                        PLUGINS_JSON,
                        Some(&[
                            "plugin",
                            "marketplace",
                            "add",
                            "skills-yaml/registry",
                            "--ref",
                            SHA,
                        ]),
                        &["plugin", "add", "toolkit@registry"],
                        &["plugin", "remove", "toolkit@registry"],
                    ),
                    (Agent::Copilot, _) => (
                        (&["plugin", "list"], Captured),
                        Some(&["plugin", "marketplace", "add", &pinned]),
                        &["plugin", "install", "toolkit@registry"],
                        &["plugin", "uninstall", "toolkit"],
                    ),
                    (Agent::Antigravity, Route::Marketplace) => (
                        PLUGINS_JSON,
                        None,
                        &["plugin", "install", "toolkit@registry"],
                        &["plugin", "uninstall", "toolkit"],
                    ),
                    (Agent::Antigravity, Route::Directory) => (
                        PLUGINS_JSON,
                        None,
                        &["plugin", "install", path],
                        &["plugin", "uninstall", "toolkit"],
                    ),
                    (Agent::GeminiCli, _) => (
                        (&["extensions", "list"], Captured),
                        None,
                        &["extensions", "install", path],
                        &["extensions", "uninstall", "toolkit"],
                    ),
                    _ => unreachable!(),
                };
            let mut replies = vec![output(version(cap.agent), true), listing(cap, vec![])];
            let mut calls = vec![VERSION, read];
            if let Some(register) = register {
                replies.push(output("", true));
                calls.push((register, Interactive));
            }
            replies.extend([output("", true), listing(cap, vec![native(cap, &release)])]);
            calls.extend([(install, Interactive), read]);
            let mut fake = runner(replies);
            let state = install_with_capabilities(
                &mut fake,
                cap.agent,
                cap.scope,
                &release,
                None,
                &[cap],
                |_| Ok((DIGEST, directory)),
            );
            assert_eq!(state.status, Status::Installed, "{cap:?}: {}", state.reason);
            assert_eq!(state.verified, Some(owned(cap, &release)));
            assert_calls(&fake, &calls);
            if let Some(export) = export {
                assert!(!export.exists());
            }

            let mut fake = runner([
                output(version(cap.agent), true),
                listing(cap, vec![native(cap, &release)]),
                output("", true),
                listing(cap, vec![]),
            ]);
            uninstall_with_capabilities(
                &mut fake,
                cap.agent,
                &state.verified.unwrap(),
                true,
                &[cap],
                || Ok(DIGEST),
            )
            .unwrap();
            assert_calls(&fake, &[VERSION, read, (remove, Interactive), read]);
        }
    }

    #[test]
    fn wrong_product_or_invalid_probe_stops_before_readback() {
        let release = release("2.0.0", SHA);
        for bytes in [
            b"Grok 1.2.3".as_slice(),
            b"Not Claude Code 1.2.3",
            b"1.2.3",
            b"",
            b"\xff",
            b"Claude Code 1.x",
            b"Claude Code 1.2.3\nGrok 1.2.3",
            b"Claude Code 1.2.4",
        ] {
            let mut fake = runner([output(bytes, true)]);
            assert_eq!(
                attempt(&mut fake, CLAUDE, &release, None).status,
                Status::Failed
            );
            assert_calls(&fake, &[VERSION]);
        }
    }

    #[test]
    fn invalid_native_arguments_stop_before_mutation() {
        for invalid in ["", "--yes", "tool\0kit"] {
            for field in ["id", "marketplace", "sha"] {
                let mut release = release("2.0.0", SHA);
                match field {
                    "id" => release.id = invalid.into(),
                    "marketplace" => release.source.marketplace = invalid.into(),
                    "sha" => release.resolved_sha = invalid.into(),
                    _ => unreachable!(),
                }
                let mut fake = runner([output(version(Agent::Claude), true)]);
                assert_eq!(
                    attempt(&mut fake, CLAUDE, &release, None).status,
                    Status::Failed
                );
                assert_calls(&fake, &[VERSION]);
            }
        }
    }

    #[test]
    fn terminal_is_required_only_for_mutation_and_mixed_results_remain_distinct() {
        let release = release("2.0.0", SHA);
        let replies = [
            output(version(Agent::Claude), true),
            listing(CLAUDE, vec![native(CLAUDE, &release)]),
        ];
        let mut existing = runner(replies);
        existing.terminal = false;
        let installed = attempt(&mut existing, CLAUDE, &release, None);
        assert_eq!(installed.ownership, Some(Ownership::External));
        assert_calls(&existing, &[VERSION, PLUGINS_JSON]);

        let mut absent = runner([
            output(version(Agent::Claude), true),
            listing(CLAUDE, vec![]),
        ]);
        absent.terminal = false;
        let manual = attempt(&mut absent, CLAUDE, &release, None);
        assert!(manual.reason.contains("requires a terminal"));
        assert!(manual.verified.is_none());
        assert_calls(&absent, &[VERSION, PLUGINS_JSON]);

        let mut invalid = runner([output("unrelated", true)]);
        let failed = attempt(&mut invalid, CLAUDE, &release, None);
        let mut global_only = FakeRunner::default();
        let global = attempt(
            &mut global_only,
            Capability {
                agent: Agent::Codex,
                ..CLAUDE
            },
            &release,
            None,
        );
        assert_calls(&invalid, &[VERSION]);
        assert_calls(&global_only, &[]);
        assert_eq!(
            [
                installed.status,
                manual.status,
                failed.status,
                global.status
            ],
            [
                Status::Installed,
                Status::ManualActionRequired,
                Status::Failed,
                Status::RequiresGlobal
            ]
        );
    }

    #[test]
    fn declined_registration_and_install_stop_without_retry() {
        let release = release("2.0.0", SHA);
        let previous = owned(CLAUDE, &release);
        let pinned = format!("skills-yaml/registry#{SHA}");
        let register = (
            &[
                "plugin",
                "marketplace",
                "add",
                pinned.as_str(),
                "--scope",
                "project",
            ][..],
            Interactive,
        );
        for declined_registration in [true, false] {
            let mut replies = vec![
                output(version(Agent::Claude), true),
                listing(CLAUDE, vec![]),
                output("", !declined_registration),
            ];
            let mut calls = vec![VERSION, PLUGINS_JSON, register];
            if !declined_registration {
                replies.push(output("", false));
                calls.push(CLAUDE_INSTALL);
            }
            let mut fake = runner(replies);
            let state = attempt(&mut fake, CLAUDE, &release, Some(&previous));
            assert_eq!(state.status, Status::Failed);
            assert_eq!(state.verified.as_ref(), Some(&previous));
            assert_calls(&fake, &calls);
        }
    }

    #[test]
    fn check_rejects_missing_invalid_or_drifted_readback() {
        let release = release("2.0.0", SHA);
        let installed = owned(CLAUDE, &release);
        let entry = native(CLAUDE, &release);
        let mut invalid = vec![
            listing(CLAUDE, vec![]),
            listing(CLAUDE, vec![entry.clone(), entry.clone()]),
            output("malformed", true),
            output(b"\xff", true),
            output("[]", false),
        ];
        for (key, value) in [
            ("enabled", json!(false)),
            ("native_id", json!("toolkit@foreign")),
            ("scope", json!("user")),
            ("version", json!("2.0.1")),
            ("revision", json!(OTHER_SHA)),
            ("content_digest", json!("wrong-digest")),
        ] {
            let mut changed = entry.clone();
            changed[key] = value;
            invalid.push(listing(CLAUDE, vec![changed]));
        }
        let mut missing_evidence = entry.clone();
        missing_evidence["revision"] = Value::Null;
        missing_evidence["content_digest"] = Value::Null;
        invalid.push(listing(CLAUDE, vec![missing_evidence]));
        let mut missing_field = entry.clone();
        missing_field.as_object_mut().unwrap().remove("enabled");
        invalid.push(listing(CLAUDE, vec![missing_field]));
        for response in invalid {
            let mut fake = runner([output(version(Agent::Claude), true), response]);
            let cap =
                qualified_operation(&mut fake, Agent::Claude, Scope::Project, &[CLAUDE]).unwrap();
            assert!(check_qualified(&mut fake, cap, &installed, DIGEST).is_err());
            assert_calls(&fake, &[VERSION, PLUGINS_JSON]);
        }
        for omitted in ["revision", "content_digest"] {
            let mut valid = entry.clone();
            valid[omitted] = Value::Null;
            let mut fake = runner([
                output(version(Agent::Claude), true),
                listing(CLAUDE, vec![valid]),
            ]);
            let cap =
                qualified_operation(&mut fake, Agent::Claude, Scope::Project, &[CLAUDE]).unwrap();
            check_qualified(&mut fake, cap, &installed, DIGEST).unwrap();
            assert_calls(&fake, &[VERSION, PLUGINS_JSON]);
        }
    }

    #[test]
    fn install_does_not_claim_unverified_creation_or_replace_external_install() {
        let release = release("2.0.0", SHA);
        let mut drifted = native(CLAUDE, &release);
        drifted["revision"] = json!(OTHER_SHA);
        for after_install in [false, true] {
            let mut replies = vec![output(version(Agent::Claude), true)];
            let mut calls = vec![VERSION, PLUGINS_JSON];
            let pinned = format!("skills-yaml/registry#{SHA}");
            let register: &[&str] = &[
                "plugin",
                "marketplace",
                "add",
                &pinned,
                "--scope",
                "project",
            ];
            if after_install {
                replies.extend([listing(CLAUDE, vec![]), output("", true), output("", true)]);
                calls.extend([(register, Interactive), CLAUDE_INSTALL, PLUGINS_JSON]);
            }
            replies.push(listing(CLAUDE, vec![drifted.clone()]));
            let mut fake = runner(replies);
            let state = attempt(&mut fake, CLAUDE, &release, None);
            assert_eq!(state.status, Status::Failed);
            assert!(state.verified.is_none());
            assert_calls(&fake, &calls);
        }
    }

    #[test]
    fn matching_install_preserves_ownership_and_failed_repin_preserves_evidence() {
        let prior = release("2.0.0", SHA);
        let repin = release("2.1.0", OTHER_SHA);
        for ownership in [Ownership::SkmOwned, Ownership::External] {
            let previous = VerifiedInstallation {
                ownership,
                ..owned(CLAUDE, &prior)
            };
            for requested in [&prior, &repin] {
                let mut fake = runner([
                    output(version(Agent::Claude), true),
                    listing(CLAUDE, vec![native(CLAUDE, &prior)]),
                ]);
                let state = attempt(&mut fake, CLAUDE, requested, Some(&previous));
                if requested == &prior {
                    assert_eq!(state.status, Status::Installed);
                } else {
                    assert_eq!(state.status, Status::Failed);
                    assert!(state.reason.contains("qualified restoration support"));
                }
                assert_eq!(state.verified.as_ref(), Some(&previous));
                assert_eq!(state.ownership, Some(ownership));
                assert_eq!(state.actual_scope, Some(Scope::Project));
                assert_eq!(state.native_id.as_deref(), Some("toolkit@registry"));
                assert_calls(&fake, &[VERSION, PLUGINS_JSON]);
            }
        }
        let mut fake = runner([output(version(Agent::Claude), true)]);
        assert!(!can_restore(&mut fake, Agent::Claude, Scope::Project));
        assert_calls(&fake, &[VERSION]);
    }

    #[test]
    fn uninstall_requires_exclusive_ownership_current_evidence_and_terminal() {
        let release = release("2.0.0", SHA);
        for (ownership, last_owner) in [(Ownership::External, true), (Ownership::SkmOwned, false)] {
            let installed = VerifiedInstallation {
                ownership,
                ..owned(CLAUDE, &release)
            };
            let mut fake = FakeRunner::default();
            assert!(uninstall_with_capabilities(
                &mut fake,
                Agent::Claude,
                &installed,
                last_owner,
                &[CLAUDE],
                || Ok(DIGEST)
            )
            .is_err());
            assert_calls(&fake, &[]);
        }
        for drift in [false, true] {
            let installed = owned(CLAUDE, &release);
            let mut entry = native(CLAUDE, &release);
            if drift {
                entry["revision"] = json!(OTHER_SHA);
            }
            let mut fake = runner([
                output(version(Agent::Claude), true),
                listing(CLAUDE, vec![entry]),
            ]);
            fake.terminal = drift;
            assert!(uninstall_with_capabilities(
                &mut fake,
                Agent::Claude,
                &installed,
                true,
                &[CLAUDE],
                || Ok(DIGEST)
            )
            .is_err());
            assert_calls(&fake, &[VERSION, PLUGINS_JSON]);
        }
    }

    #[test]
    fn failed_uninstall_preserves_evidence() {
        let release = release("2.0.0", SHA);
        let installed = owned(CLAUDE, &release);
        let entry = native(CLAUDE, &release);
        for command_succeeded in [false, true] {
            let mut replies = vec![
                output(version(Agent::Claude), true),
                listing(CLAUDE, vec![entry.clone()]),
                output("", command_succeeded),
            ];
            let mut calls = vec![VERSION, PLUGINS_JSON, CLAUDE_REMOVE];
            if command_succeeded {
                replies.push(listing(CLAUDE, vec![entry.clone()]));
                calls.push(PLUGINS_JSON);
            }
            let mut fake = runner(replies);
            assert!(uninstall_with_capabilities(
                &mut fake,
                Agent::Claude,
                &installed,
                true,
                &[CLAUDE],
                || Ok(DIGEST)
            )
            .is_err());
            assert_eq!(installed, owned(CLAUDE, &release));
            assert_calls(&fake, &calls);
        }
    }
}
