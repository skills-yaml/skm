// Consumed by native adapters in Wave 2
#[allow(dead_code)]
pub(crate) mod runner;

use crate::config::{supports_plugins, SkillsConfig};
use serde::Serialize;
pub(crate) mod lock;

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

fn scope_decision(agent: &str, global: bool) -> (&'static str, &'static str) {
    if !global && agent != "claude" {
        return (
            "requires-global",
            "Declare this plugin in ~/.skm/skills.yaml and run `skm install --global`.",
        );
    }
    if agent == "cursor" {
        return (
            "manual-action-required",
            "Use Cursor's in-app plugin interface to install the exact declared release from a verified marketplace when a pinned route is available.",
        );
    }
    (
        "failed",
        "Native installation for this agent and scope is awaiting qualification.",
    )
}

pub(crate) fn report_install_preflight(
    config: &SkillsConfig,
    global: bool,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let requested_scope = if global { "user" } else { "project" };
    let mut targets = Vec::new();
    for plugin in &config.plugins {
        let namespace = plugin.validate_pin()?;
        let agents = plugin.agents.as_deref().unwrap_or(&config.agents);
        for agent in agents.iter().filter(|agent| supports_plugins(agent)) {
            let (status, reason) = scope_decision(agent, global);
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
