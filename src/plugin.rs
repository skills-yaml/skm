pub(crate) mod adapters;
pub(crate) mod lock;
#[allow(dead_code, reason = "T6 resolves and uses SystemRunner")]
pub(crate) mod runner;

use self::adapters::Agent;
use self::lock::{Scope, Status};
use crate::config::{supports_plugins, SkillsConfig};
use serde::Serialize;

#[derive(Serialize)]
struct Target<'a> {
    plugin: String,
    version: &'a str,
    agent: &'a str,
    requested_scope: &'static str,
    actual_scope: Option<&'static str>,
    status: &'static str,
    reason: &'static str,
}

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
    let mut targets = Vec::new();
    for plugin in &config.plugins {
        let namespace = plugin.validate_pin()?;
        let agents = plugin.agents.as_deref().unwrap_or(&config.agents);
        for agent in agents.iter().filter(|agent| supports_plugins(agent)) {
            let (status, reason) = match Agent::parse(agent)?.scope_decision(scope) {
                Some((Status::RequiresGlobal, reason)) => ("requires-global", reason),
                Some((Status::ManualActionRequired, reason)) => ("manual-action-required", reason),
                _ => (
                    "failed",
                    "Native installation for this agent and scope is awaiting qualification.",
                ),
            };
            targets.push(Target {
                plugin: format!("{namespace}/{}", plugin.name),
                version: &plugin.version,
                agent,
                requested_scope,
                actual_scope: None,
                status,
                reason,
            });
        }
    }

    if json {
        println!("{}", serde_json::json!({"plugins": targets}));
    } else {
        for target in &targets {
            println!(
                "{}@{} [{}, {}] {}. {}",
                target.plugin,
                target.version,
                target.agent,
                target.requested_scope,
                target.status,
                target.reason
            );
        }
    }
    if targets.is_empty() {
        return Err("Plugin install requires at least one plugin-capable agent".into());
    }
    Err("Plugin installation incomplete".into())
}

#[allow(dead_code)] // Consumed by T6 plugin engine
pub(crate) mod delivery;
