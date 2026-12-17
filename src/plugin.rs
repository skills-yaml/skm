pub(crate) mod adapters;
pub(crate) mod delivery;
pub(crate) mod engine;
pub(crate) mod lock;
pub(crate) mod runner;

use self::adapters::Agent;
use self::engine::{Report, TargetResult};
use self::lock::{Scope, Status};
use crate::config::{supports_plugins, SkillsConfig};

pub(crate) fn report_install_preflight(
    config: &SkillsConfig,
    global: bool,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let (scope, requested_scope) = if global {
        (Scope::User, "user")
    } else {
        (Scope::Project, "project")
    };
    let mut report = Report {
        plugins: Vec::new(),
        pending_recovery: false,
    };
    for plugin in &config.plugins {
        let namespace = plugin.validate_pin()?;
        let agents = plugin.agents.as_deref().unwrap_or(&config.agents);
        for agent in agents.iter().filter(|agent| supports_plugins(agent)) {
            let (status, reason) = engine::unavailable(Agent::parse(agent)?, scope).unwrap_or((
                Status::Failed,
                "Native plugin delivery requires installation preflight.",
            ));
            report.plugins.push(TargetResult {
                plugin: format!("{namespace}/{}", plugin.name),
                version: plugin.version.clone(),
                agent: agent.clone(),
                requested_scope: scope,
                actual_scope: None,
                ownership: None,
                status,
                reason: reason.into(),
                retained_version: None,
            });
        }
    }

    if json {
        println!("{}", serde_json::json!({"plugins": report.plugins}));
    } else {
        for target in &report.plugins {
            let status = match target.status {
                Status::Installed => "installed",
                Status::RequiresGlobal => "requires-global",
                Status::ManualActionRequired => "manual-action-required",
                Status::Failed => "failed",
            };
            println!(
                "{}@{} [{}, {}] {}. {}",
                target.plugin, target.version, target.agent, requested_scope, status, target.reason
            );
        }
    }
    if report.plugins.is_empty() {
        return Err("Plugin install requires at least one plugin-capable agent".into());
    }
    if report.incomplete() {
        return Err("Plugin installation incomplete".into());
    }
    Ok(())
}
