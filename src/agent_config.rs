use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
pub struct Config {
    pub pi: PathBuf,
    pub pi_agent_dir: PathBuf,
    pub credential_env: Vec<String>,
    pub workflows: Vec<Workflow>,
}

#[derive(Clone, Debug)]
pub struct Workflow {
    pub event: Event,
    pub agent: String,
    pub profile: Profile,
    pub repositories: Vec<Repository>,
    pub adr_paths: Vec<String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Repository {
    Local(PathBuf),
    Github(String),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Runner {
    Pi,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    #[serde(alias = "read_source")]
    Read,
    Grep,
    Find,
    #[serde(alias = "list_source")]
    Ls,
}

impl Tool {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Grep => "grep",
            Self::Find => "find",
            Self::Ls => "ls",
        }
    }
}

fn recorded_tools<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Tool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Recorded {
        List(Vec<Tool>),
        Legacy(Legacy),
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    enum Legacy {
        SnapshotReadonly,
    }

    Ok(match Recorded::deserialize(d)? {
        Recorded::List(tools) => tools,
        Recorded::Legacy(Legacy::SnapshotReadonly) => Vec::new(),
    })
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Output {
    ReviewFindings,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
pub enum Event {
    #[serde(rename = "plan.submitted")]
    PlanSubmitted,
    #[serde(rename = "revision.submitted")]
    RevisionSubmitted,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub runner: Runner,
    pub model: String,
    #[serde(deserialize_with = "recorded_tools")]
    pub tools: Vec<Tool>,
    pub output: Output,
    pub timeout_seconds: u32,
    pub prompt: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Agent {
    runner: Runner,
    model: String,
    prompt_file: PathBuf,
    tools: Vec<Tool>,
    output: Output,
    timeout_seconds: u32,
}

#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "kebab-case")]
enum Builtin {
    PlanAlignment,
}

impl Builtin {
    fn definition(self) -> (&'static str, Event, &'static str) {
        match self {
            Self::PlanAlignment => (
                "builtin:plan-alignment",
                Event::RevisionSubmitted,
                include_str!("prompts/plan-alignment.md"),
            ),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuiltinSettings {
    model: String,
    tools: Vec<Tool>,
    timeout_seconds: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    on: Event,
    agent: String,
    repositories: Vec<String>,
    #[serde(default)]
    adr_paths: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    pi: Option<PathBuf>,
    pi_agent_dir: Option<PathBuf>,
    #[serde(default)]
    credential_env: Vec<String>,
    #[serde(default)]
    agents: BTreeMap<String, Agent>,
    #[serde(default)]
    builtin_agents: BTreeMap<Builtin, BuiltinSettings>,
    #[serde(default)]
    workflows: Vec<Rule>,
}

pub const MAX_TIMEOUT: u32 = 600;

fn validate_settings(name: &str, model: &str, timeout: u32) -> anyhow::Result<()> {
    ensure!(
        (1..=MAX_TIMEOUT).contains(&timeout),
        "invalid timeout for {name}"
    );
    ensure!(
        model
            .split_once('/')
            .is_some_and(|(provider, id)| !provider.is_empty() && !id.is_empty())
            && model.len() <= 256
            && !model.chars().any(char::is_whitespace),
        "model for {name} must be provider/model-id"
    );
    Ok(())
}

impl Config {
    pub fn discover(explicit: Option<&Path>, home: Option<&Path>) -> anyhow::Result<Option<Self>> {
        let path = match explicit {
            Some(path) => path.to_path_buf(),
            None => {
                let Some(home) = home.filter(|home| home.is_absolute()) else {
                    return Ok(None);
                };
                let path = home.join(".config/software-factory/factory.toml");
                match fs::symlink_metadata(&path) {
                    Ok(_) => path,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(error) => {
                        return Err(error).with_context(|| format!("checking {}", path.display()));
                    }
                }
            }
        };
        Self::load(&path).with_context(|| format!("loading agent config {}", path.display()))
    }

    fn load(path: &Path) -> anyhow::Result<Option<Self>> {
        ensure!(path.is_absolute(), "agent config path must be absolute");
        let path = path.canonicalize().context("resolving agent config")?;
        let dir = path
            .parent()
            .context("agent config needs a parent directory")?;
        let file: File = toml::from_str(&fs::read_to_string(&path)?)?;
        if file.workflows.is_empty() {
            return Ok(None);
        }
        let pi = file
            .pi
            .context("pi is required when workflows are configured")?;
        let pi_agent_dir = file
            .pi_agent_dir
            .context("pi_agent_dir is required when workflows are configured")?;
        ensure!(
            pi.is_absolute() && pi.is_file(),
            "pi must be an absolute executable path"
        );
        ensure!(
            pi_agent_dir.is_absolute() && pi_agent_dir.is_dir(),
            "pi_agent_dir must be an existing absolute directory"
        );
        ensure!(
            file.credential_env.iter().all(|key| key.len() <= 80
                && key.ends_with("_API_KEY")
                && key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')),
            "credential_env only accepts provider *_API_KEY names"
        );
        let mut profiles = BTreeMap::new();
        for (name, agent) in file.agents {
            ensure!(
                !name.is_empty()
                    && name.len() <= 80
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                "invalid agent name: {name}"
            );
            validate_settings(&name, &agent.model, agent.timeout_seconds)?;
            let prompt_path = dir
                .join(&agent.prompt_file)
                .canonicalize()
                .with_context(|| format!("resolving prompt for {name}"))?;
            ensure!(
                prompt_path.starts_with(dir)
                    && prompt_path.is_file()
                    && fs::metadata(&prompt_path)?.len() <= 16 * 1024,
                "prompt for {name} must be a file of at most 16 KiB inside the config directory"
            );
            let prompt = fs::read_to_string(prompt_path)?;
            ensure!(
                !prompt.trim().is_empty(),
                "prompt for {name} cannot be empty"
            );
            profiles.insert(
                name,
                Profile {
                    runner: agent.runner,
                    model: agent.model,
                    tools: agent.tools,
                    output: agent.output,
                    timeout_seconds: agent.timeout_seconds,
                    prompt,
                },
            );
        }
        let mut builtin_events = BTreeMap::new();
        for (builtin, settings) in file.builtin_agents {
            let (name, event, prompt) = builtin.definition();
            validate_settings(name, &settings.model, settings.timeout_seconds)?;
            builtin_events.insert(name, event);
            profiles.insert(
                name.to_owned(),
                Profile {
                    runner: Runner::Pi,
                    model: settings.model,
                    tools: settings.tools,
                    output: Output::ReviewFindings,
                    timeout_seconds: settings.timeout_seconds,
                    prompt: prompt.to_owned(),
                },
            );
        }
        let mut workflows = Vec::new();
        let mut matches = BTreeSet::new();
        for rule in file.workflows {
            let profile = profiles
                .get(&rule.agent)
                .with_context(|| format!("unknown agent: {}", rule.agent))?
                .clone();
            if let Some(event) = builtin_events.get(rule.agent.as_str()) {
                ensure!(rule.on == *event, "{} requires {event:?}", rule.agent);
            }
            ensure!(
                rule.on != Event::PlanSubmitted || profile.tools.is_empty(),
                "plan workflow for {} requires tools = []",
                rule.agent
            );
            ensure!(
                !rule.repositories.is_empty(),
                "workflow for {} needs at least one repository",
                rule.agent
            );
            ensure!(
                rule.adr_paths.len() <= 16
                    && rule.adr_paths.iter().all(|path| !path.is_empty()
                        && path.len() <= 512
                        && !path.chars().any(char::is_control)
                        && Path::new(path)
                            .components()
                            .all(|part| matches!(part, Component::Normal(_)))),
                "invalid ADR paths for {}",
                rule.agent
            );
            let repositories = rule
                .repositories
                .into_iter()
                .map(|value| {
                    let selector = if let Some(slug) = value.strip_prefix("github:") {
                        Repository::Github(crate::git::github_slug(slug).with_context(|| {
                            format!("invalid GitHub repository selector: {value}")
                        })?)
                    } else {
                        let root = Path::new(&value);
                        ensure!(
                            root.is_absolute(),
                            "expected an absolute checkout path or github:owner/repo: {value}"
                        );
                        Repository::Local(crate::git::common_dir(root).with_context(|| {
                            format!("resolving Git directory for {}", root.display())
                        })?)
                    };
                    ensure!(
                        matches.insert((rule.on, rule.agent.clone(), selector.clone())),
                        "duplicate workflow for {} and {value}",
                        rule.agent
                    );
                    Ok(selector)
                })
                .collect::<anyhow::Result<_>>()?;
            workflows.push(Workflow {
                event: rule.on,
                agent: rule.agent,
                profile,
                repositories,
                adr_paths: rule.adr_paths,
            });
        }
        Ok(Some(Self {
            pi,
            pi_agent_dir,
            credential_env: file.credential_env,
            workflows,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_legacy_profiles_remain_tool_free() -> anyhow::Result<()> {
        let profile: Profile = serde_json::from_value(serde_json::json!({
            "runner": "pi",
            "model": "fixture/model",
            "tools": "snapshot-readonly",
            "output": "review-findings",
            "timeout_seconds": 5,
            "prompt": "Review the snapshot."
        }))?;
        assert!(profile.tools.is_empty());
        Ok(())
    }

    #[test]
    fn discovers_default_config_and_honors_explicit_override() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let default = home.path().join(".config/software-factory/factory.toml");
        assert!(Config::discover(None, Some(home.path()))?.is_none());
        assert!(Config::discover(Some(&default), Some(home.path())).is_err());
        fs::create_dir_all(default.parent().context("missing config directory")?)?;
        fs::write(&default, "# no workflows")?;
        assert!(Config::discover(None, Some(home.path()))?.is_none());
        fs::write(&default, "bad config")?;
        assert!(Config::discover(None, Some(home.path())).is_err());
        let other = home.path().join("other.toml");
        fs::write(&other, "workflows = []")?;
        assert!(Config::discover(Some(&other), Some(home.path()))?.is_none());
        Ok(())
    }
}
