use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SkillSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Entry kind: "skill" (default, omitted) or "bundle".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl SkillSpec {
    /// Returns true when this entry is a registry-published bundle.
    pub fn is_bundle(&self) -> bool {
        self.kind.as_deref() == Some("bundle")
    }

    /// Validates the kind field value. Returns an error for unsupported kinds.
    pub fn validate_kind(&self) -> Result<(), Box<dyn std::error::Error>> {
        match self.kind.as_deref() {
            None | Some("skill") => Ok(()),
            Some("bundle") => {
                if self.path.is_some() {
                    return Err(format!("Bundle '{}' cannot use a local path", self.name).into());
                }
                if self.source.as_deref().is_none_or(str::is_empty) {
                    return Err(format!(
                        "Bundle '{}' requires an explicit registry source",
                        self.name
                    )
                    .into());
                }
                crate::linker::validate_skill_name(&self.name)?;
                if self.name.split('/').count() != 2 {
                    return Err(format!("Bundle ID must be namespace/name: {}", self.name).into());
                }
                Ok(())
            }
            Some(other) => Err(format!(
                "Invalid skill kind '{other}' for '{}'; expected 'skill' or 'bundle'",
                self.name
            )
            .into()),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ToolkitSelection {
    pub manifest: String,
    pub version: String,
}

impl SkillSpec {
    /// Parse skill spec with version (e.g., "my-skill@v1.2.0")
    pub fn parse_with_version(
        input: &str,
    ) -> Result<(String, Option<String>), Box<dyn std::error::Error>> {
        if let Some(at_pos) = input.rfind('@') {
            let name = &input[..at_pos];
            let version = Some(input[at_pos + 1..].to_string());
            Ok((name.to_string(), version))
        } else {
            Ok((input.to_string(), None))
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginSpec {
    pub name: String,
    pub version: String,
    pub source: PluginSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginSource {
    pub marketplace: String,
    pub path: String,
    pub r#ref: String,
}

impl PluginSpec {
    pub(crate) fn validate_pin(&self) -> Result<&str, Box<dyn std::error::Error>> {
        if self.source.marketplace != "skills-yaml/registry" {
            return Err(format!(
                "Plugin '{}' requires the skills-yaml/registry marketplace",
                self.name
            )
            .into());
        }
        if self.name.len() > 64 || crate::linker::valid_id(&self.name).is_err() {
            return Err(format!("Invalid plugin ID '{}'", self.name).into());
        }
        if !valid_plugin_version(&self.version) {
            return Err(
                format!("Plugin '{}' requires an exact Registry version", self.name).into(),
            );
        }

        let (namespace, _) = self
            .source
            .path
            .strip_prefix("plugins/")
            .and_then(|path| path.split_once('/'))
            .ok_or("Plugin source path must be plugins/<namespace>/<id>/v<version>")?;
        if crate::linker::valid_id(namespace).is_err() {
            return Err(format!("Invalid plugin namespace '{namespace}'").into());
        }
        let release = format!("{namespace}/{}/v{}", self.name, self.version);
        if self.source.path != format!("plugins/{release}") {
            return Err(format!(
                "Plugin '{}' source path must match its name and version",
                self.name
            )
            .into());
        }
        if self.source.r#ref != format!("plugin/{release}") {
            return Err(format!(
                "Plugin '{}' source ref must match its release tag",
                self.name
            )
            .into());
        }
        Ok(namespace)
    }
}

// Match the Registry's SEMVER_PATTERN, without imposing an integer size limit.
pub(crate) fn valid_plugin_version(version: &str) -> bool {
    fn number(value: &str) -> bool {
        !value.is_empty()
            && (value == "0" || !value.starts_with('0'))
            && value.bytes().all(|byte| byte.is_ascii_digit())
    }

    fn identifier(value: &str) -> bool {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    }

    let (version, build) = version
        .split_once('+')
        .map_or((version, None), |(version, build)| (version, Some(build)));
    let (core, prerelease) = version
        .split_once('-')
        .map_or((version, None), |(core, prerelease)| {
            (core, Some(prerelease))
        });
    let mut parts = core.split('.');
    [parts.next(), parts.next(), parts.next()]
        .into_iter()
        .all(|part| part.is_some_and(number))
        && parts.next().is_none()
        && prerelease.is_none_or(|value| {
            value.split('.').all(|part| {
                identifier(part)
                    && (number(part)
                        || part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '-'))
            })
        })
        && build.is_none_or(|value| value.split('.').all(identifier))
}

pub(crate) fn supports_plugins(agent: &str) -> bool {
    matches!(
        agent,
        "claude" | "codex" | "copilot" | "antigravity" | "gemini-cli" | "cursor"
    )
}

pub(crate) fn validate_plugin_declarations(
    plugins: &[PluginSpec],
    manifest_agents: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    if plugins.is_empty() {
        return Ok(());
    }
    crate::linker::validate_agents(manifest_agents)?;

    let mut targets = HashSet::new();
    for plugin in plugins {
        let namespace = plugin.validate_pin()?;
        for agent in plugin.agents.as_deref().unwrap_or(manifest_agents) {
            if !supports_plugins(agent) {
                if plugin.agents.is_some() {
                    return Err(format!(
                        "Plugin '{}' does not support agent '{agent}'",
                        plugin.name
                    )
                    .into());
                }
                continue;
            }
            if !targets.insert((namespace, plugin.name.as_str(), agent.as_str())) {
                return Err(format!(
                    "Duplicate plugin target '{namespace}/{}' for '{agent}'",
                    plugin.name
                )
                .into());
            }
        }
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SkillsConfig {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registries: Option<HashMap<String, String>>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub skills: Vec<SkillSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolkit: Option<ToolkitSelection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bundles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginSpec>,
    /// Publisher-owned configuration is retained without interpretation.
    #[serde(flatten)]
    pub metadata: BTreeMap<String, serde_yaml::Value>,
}

impl SkillsConfig {
    pub fn load_from_file<P: AsRef<Path>>(path: P) -> Result<Self, Box<dyn std::error::Error>> {
        let mut file = File::open(path)?;
        let mut contents = String::new();
        file.read_to_string(&mut contents)?;
        let config: SkillsConfig = serde_yaml::from_str(&contents)?;
        for skill in &config.skills {
            skill.validate_kind()?;
        }
        config.validate_plugins()?;
        Ok(config)
    }

    pub(crate) fn validate_plugins(&self) -> Result<(), Box<dyn std::error::Error>> {
        validate_plugin_declarations(&self.plugins, &self.agents)
    }

    pub fn save_to_file<P: AsRef<Path>>(&self, path: P) -> Result<(), Box<dyn std::error::Error>> {
        let file = File::create(path)?;
        serde_yaml::to_writer(file, self)?;
        Ok(())
    }

    pub fn default_init(project_name: &str) -> Self {
        let mut registries = HashMap::new();
        registries.insert(
            "default".to_string(),
            "git@github.com:skills-yaml/registry.git".to_string(),
        );

        SkillsConfig {
            name: project_name.to_string(),
            version: Some("0.1.0".to_string()),
            registries: Some(registries),
            agents: vec![
                "claude".to_string(),
                "codex".to_string(),
                "cursor".to_string(),
                "grok".to_string(),
                "hermes".to_string(),
            ],
            skills: vec![SkillSpec {
                name: "software-development/spec".to_string(),
                version: Some("latest".to_string()),
                source: Some("default".to_string()),
                path: None,
                kind: None,
            }],
            toolkit: None,
            bundles: Vec::new(),
            profiles: Vec::new(),
            plugins: Vec::new(),
            metadata: Default::default(),
        }
    }

    /// Remove a skill from the configuration
    pub fn remove_skill(&mut self, skill_name: &str) -> Option<SkillSpec> {
        let index = self.skills.iter().position(|s| s.name == skill_name)?;
        Some(self.skills.remove(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(version: &str, agents: Option<&[&str]>) -> PluginSpec {
        PluginSpec {
            name: "toolkit".into(),
            version: version.into(),
            source: PluginSource {
                marketplace: "skills-yaml/registry".into(),
                path: format!("plugins/workspace/toolkit/v{version}"),
                r#ref: format!("plugin/workspace/toolkit/v{version}"),
            },
            agents: agents.map(|agents| agents.iter().map(|agent| (*agent).into()).collect()),
        }
    }

    #[test]
    fn plugin_manifest_round_trips_through_yaml() {
        let path = tempfile::tempdir().unwrap();
        let path = path.path().join("skills.yaml");
        let raw = "name: example\nagents: [claude]\npublisher_policy: [keep]\n";
        std::fs::write(&path, raw).unwrap();
        let mut config = SkillsConfig::load_from_file(&path).unwrap();
        assert!(config.plugins.is_empty());
        assert!(serde_yaml::to_value(&config)
            .unwrap()
            .get("plugins")
            .is_none());

        config.plugins = vec![plugin("1.2.3-rc.1+build.007", None)];
        config.save_to_file(&path).unwrap();
        let reloaded = SkillsConfig::load_from_file(&path).unwrap();
        assert_eq!(reloaded.plugins, config.plugins);
        assert_eq!(reloaded.metadata, config.metadata);
        assert!(!reloaded.metadata.contains_key("plugins"));
    }

    #[test]
    fn plugin_versions_follow_registry_pattern() {
        for version in ["0.0.0", "999999999999999999999.0.0", "1.2.3-rc.0+build.007"] {
            assert!(plugin(version, None).validate_pin().is_ok(), "{version}");
        }
        for version in [
            "latest",
            "v1.2.3",
            "01.2.3",
            "1.2",
            "1.2.3.4",
            "1.2.3-",
            "1.2.3-01",
            "1.2.3-1rc",
            "1.2.3-rc..1",
            "1.2.3+",
            "1.2.3+build_1",
        ] {
            assert!(plugin(version, None).validate_pin().is_err(), "{version}");
        }
    }

    #[test]
    fn plugin_source_must_match_literal_coordinates() {
        let valid = plugin("1.2.3", None);
        for path in [
            "./plugins/workspace/toolkit/v1.2.3",
            "plugins/../toolkit/v1.2.3",
            "plugins/Workspace/toolkit/v1.2.3",
            "plugins/workspace/other/v1.2.3",
            "plugins/workspace/toolkit/v1.2.4",
            "plugins/workspace/toolkit/v1.2.3/",
            "plugins/workspace/toolkit/v1.2.3/extra",
        ] {
            let mut candidate = valid.clone();
            candidate.source.path = path.into();
            assert!(candidate.validate_pin().is_err(), "{path}");
        }
        for tag in [
            "main",
            "plugin/other/toolkit/v1.2.3",
            "plugin/workspace/toolkit/v1.2.4",
        ] {
            let mut candidate = valid.clone();
            candidate.source.r#ref = tag.into();
            assert!(candidate.validate_pin().is_err(), "{tag}");
        }
        let mut other_marketplace = valid.clone();
        other_marketplace.source.marketplace = "https://github.com/skills-yaml/registry".into();
        assert!(other_marketplace.validate_pin().is_err());
        for len in [64, 65] {
            let mut named = valid.clone();
            named.name = "a".repeat(len);
            named.source.path = format!("plugins/workspace/{}/v1.2.3", named.name);
            named.source.r#ref = format!("plugin/workspace/{}/v1.2.3", named.name);
            assert_eq!(named.validate_pin().is_ok(), len == 64);
        }
    }

    #[test]
    fn plugin_target_duplicates_include_defaults_and_different_pins() {
        let manifest_agents = ["codex".into(), "grok".into()];
        let defaults = plugin("1.2.3", None);
        for explicit in [vec!["cursor"], vec![]] {
            let other = plugin("2.0.0", Some(&explicit));
            assert!(
                validate_plugin_declarations(&[defaults.clone(), other], &manifest_agents).is_ok()
            );
        }
        let conflicting = plugin("2.0.0", Some(&["codex"]));
        let error =
            validate_plugin_declarations(&[defaults, conflicting], &manifest_agents).unwrap_err();
        assert!(error.to_string().contains("Duplicate plugin target"));

        for explicit in [&["codex", "codex"][..], &["grok"][..], &["unknown"][..]] {
            let targets = plugin("1.2.3", Some(explicit));
            assert!(validate_plugin_declarations(&[targets], &manifest_agents).is_err());
        }
    }

    #[test]
    fn publisher_configuration_round_trips_without_domain_validation() {
        let raw = "name: example\nagents: [codex]\nskills: []\nworkspace: [opaque, metadata]\ntrusted_sources: {publisher: ignored}\ncompany_policy: {edition: future, active: true}\n";
        let config: SkillsConfig = serde_yaml::from_str(raw).unwrap();
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("skills.yaml");
        config.save_to_file(&path).unwrap();
        let reloaded = SkillsConfig::load_from_file(path).unwrap();
        assert_eq!(reloaded.metadata, config.metadata);
        assert_eq!(reloaded.name, "example");
    }

    #[test]
    fn skill_kind_defaults_to_none_and_validates() {
        // Omitted kind parses as None (backward compatible).
        let raw =
            "name: example\nskills:\n  - name: acme/alpha\n    version: 1.0.0\n    source: local\n";
        let config: SkillsConfig = serde_yaml::from_str(raw).unwrap();
        assert_eq!(config.skills[0].kind, None);
        assert!(!config.skills[0].is_bundle());
        assert!(config.skills[0].validate_kind().is_ok());

        // kind: skill is valid and not a bundle.
        let raw = "name: example\nskills:\n  - name: acme/alpha\n    kind: skill\n";
        let config: SkillsConfig = serde_yaml::from_str(raw).unwrap();
        assert_eq!(config.skills[0].kind.as_deref(), Some("skill"));
        assert!(!config.skills[0].is_bundle());
        assert!(config.skills[0].validate_kind().is_ok());

        // kind: bundle is valid and recognized.
        let raw =
            "name: example\nskills:\n  - name: acme/starter\n    kind: bundle\n    source: local\n";
        let config: SkillsConfig = serde_yaml::from_str(raw).unwrap();
        assert!(config.skills[0].is_bundle());
        assert!(config.skills[0].validate_kind().is_ok());

        // Invalid kind is rejected.
        let raw = "name: example\nskills:\n  - name: acme/alpha\n    kind: widget\n";
        let config: SkillsConfig = serde_yaml::from_str(raw).unwrap();
        let err = config.skills[0].validate_kind().unwrap_err().to_string();
        assert!(err.contains("Invalid skill kind 'widget'"));
    }

    #[test]
    fn bundle_entry_round_trips_through_yaml() {
        let raw = "name: example\nskills:\n  - name: workspace/all-workspace-skills\n    kind: bundle\n    version: latest\n    source: default\n";
        let config: SkillsConfig = serde_yaml::from_str(raw).unwrap();
        assert!(config.skills[0].is_bundle());
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("skills.yaml");
        config.save_to_file(&path).unwrap();
        let reloaded = SkillsConfig::load_from_file(&path).unwrap();
        assert!(reloaded.skills[0].is_bundle());
        assert_eq!(reloaded.skills[0].name, "workspace/all-workspace-skills");
    }
    #[test]
    fn load_rejects_invalid_bundle_entries() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("skills.yaml");
        for entry in [
            "{name: acme/x, kind: widget}",
            "{name: acme/x, kind: bundle}",
            "{name: x, kind: bundle, source: default}",
            "{name: acme/x, kind: bundle, source: default, path: .}",
        ] {
            std::fs::write(&path, format!("name: example\nskills: [{entry}]\n")).unwrap();
            assert!(SkillsConfig::load_from_file(&path).is_err(), "{entry}");
        }
    }
}
