pub(crate) mod adapters;
pub(crate) mod delivery;
pub(crate) mod engine;
pub(crate) mod lock;
pub(crate) mod runner;

use self::engine::Report;
use self::lock::{Ownership, PluginLock, Scope, Status};
use crate::linker::{self, AgentSkillTarget};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn scope(global: bool) -> Scope {
    if global {
        Scope::User
    } else {
        Scope::Project
    }
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Project => "project",
        Scope::User => "user",
    }
}

pub(crate) enum Output {
    Install { json: bool },
    Check,
    List,
    Remove { preview: bool },
}

pub(crate) fn print_report(report: &Report, output: Output) -> Result<()> {
    if matches!(output, Output::Install { json: true }) {
        println!("{}", serde_json::to_string(report)?);
        return Ok(());
    }

    for target in &report.plugins {
        let status = match target.status {
            Status::Installed => match output {
                Output::Remove { preview: true } => "would remove",
                Output::Remove { preview: false } => "removed",
                _ => "installed",
            },
            Status::ManualActionRequired => "manual-action-required",
            Status::RequiresGlobal => "requires-global",
            Status::Failed => "failed",
        };
        let row = format!(
            "{}@{} [{}, {}] {status}",
            target.plugin,
            target.version,
            target.agent,
            scope_name(target.requested_scope),
        );
        let actual = target.actual_scope.map_or("none", scope_name);
        let ownership = match target.ownership {
            Some(Ownership::SkmOwned) => "skm-owned",
            Some(Ownership::External) => "external",
            None => "unknown",
        };
        let retained = target
            .retained_version
            .as_ref()
            .map_or_else(String::new, |version| format!(", retained: {version}"));
        let evidence = format!(" (actual: {actual}, ownership: {ownership}{retained})");
        match output {
            Output::List => {
                println!(" - {row}{evidence}");
                if !target.reason.is_empty() {
                    println!("   - {}", target.reason);
                }
            }
            Output::Check => {
                let prefix = if target.status == Status::Installed {
                    "[OK]"
                } else {
                    "[FAIL]"
                };
                eprintln!("{prefix} {row}. {}{evidence}", target.reason);
            }
            Output::Remove { preview: true } if target.status == Status::Installed => {
                println!("{row}.");
            }
            _ if target.ownership.is_some() => println!("{row}. {}{evidence}", target.reason),
            _ => println!("{row}. {}", target.reason),
        }
    }
    if report.pending_recovery {
        match output {
            Output::Check => eprintln!("[FAIL] Pending plugin recovery journal."),
            Output::List => println!(" - Pending plugin recovery journal."),
            _ => println!("Pending plugin recovery journal."),
        }
    }
    Ok(())
}

pub(crate) fn skill_paths(
    root: &Path,
    global: bool,
    agent: &str,
    skills: &[String],
) -> Result<Vec<PathBuf>> {
    let targets = linker::resolve_agent_skill_targets(&[agent.to_owned()], root, global)?;
    let mut paths = Vec::new();
    for target in targets {
        for skill in skills {
            let path = linker::get_skill_target_path(&target.path, skill)?;
            let scope_root = if global {
                dirs::home_dir().ok_or("Could not determine home directory")?
            } else {
                root.to_owned()
            };
            crate::installer::validate_parent(&scope_root, &path)?;
            paths.push(path);
        }
    }
    Ok(paths)
}

pub(crate) fn suppressed_links(
    root: &Path,
    global: bool,
    targets: &[AgentSkillTarget],
    records: &[PluginLock],
    checked: Option<&Report>,
) -> Result<BTreeSet<PathBuf>> {
    let mut provided = BTreeMap::<PathBuf, BTreeSet<&str>>::new();
    for record in records {
        let plugin = format!("{}/{}", record.release.namespace, record.release.id);
        for (agent, state) in &record.agents {
            let Some(verified) = &state.verified else {
                continue;
            };
            if checked.is_some_and(|report| {
                !report.plugins.iter().any(|target| {
                    target.plugin == plugin
                        && target.agent == *agent
                        && target.status == Status::Installed
                })
            }) {
                continue;
            }
            for path in skill_paths(root, global, agent, &verified.release.provided_skills)? {
                provided.entry(path).or_default().insert(agent);
            }
        }
    }
    provided.retain(|path, providers| {
        targets.iter().any(|target| {
            path.parent() == Some(target.path.as_path())
                && target
                    .agents
                    .iter()
                    .all(|agent| providers.contains(agent.as_str()))
        })
    });
    Ok(provided.into_keys().collect())
}
