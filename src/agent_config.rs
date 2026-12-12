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
#[serde(rename_all = "kebab-case")]
pub enum Tools {
    SnapshotReadonly,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Output {
    ReviewFindings,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Input {
    RevisionSnapshot,
}

#[derive(Clone, Debug, Deserialize)]
enum Event {
    #[serde(rename = "revision.submitted")]
    RevisionSubmitted,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub runner: Runner,
    pub model: String,
    pub tools: Tools,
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
    tools: Tools,
    output: Output,
    timeout_seconds: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    on: Event,
    agent: String,
    input: Input,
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
    workflows: Vec<Rule>,
}

pub const MAX_TIMEOUT: u32 = 600;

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
            ensure!(
                (1..=MAX_TIMEOUT).contains(&agent.timeout_seconds),
                "invalid timeout for {name}"
            );
            ensure!(
                agent
                    .model
                    .split_once('/')
                    .is_some_and(|(provider, id)| !provider.is_empty() && !id.is_empty())
                    && agent.model.len() <= 256
                    && !agent.model.chars().any(char::is_whitespace),
                "model for {name} must be provider/model-id"
            );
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
        let mut workflows = Vec::new();
        let mut matches = BTreeSet::new();
        for rule in file.workflows {
            let (Event::RevisionSubmitted, Input::RevisionSnapshot) = (rule.on, rule.input);
            let profile = profiles
                .get(&rule.agent)
                .with_context(|| format!("unknown agent: {}", rule.agent))?
                .clone();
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
                        matches.insert((rule.agent.clone(), selector.clone())),
                        "duplicate workflow for {} and {value}",
                        rule.agent
                    );
                    Ok(selector)
                })
                .collect::<anyhow::Result<_>>()?;
            workflows.push(Workflow {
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
