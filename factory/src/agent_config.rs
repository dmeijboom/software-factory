use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::Ipv4Addr,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
pub struct Config {
    pub pi: PathBuf,
    pub pi_agent_dir: PathBuf,
    pub credential_env: Vec<String>,
    pub max_concurrent_checks: u32,
    pub contextual_review: bool,
    pub workflows: Vec<Workflow>,
    pub publication_report: Profile,
    pub finding_explanation: Profile,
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
    ReadDocs,
}

impl Tool {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Grep => "grep",
            Self::Find => "find",
            Self::Ls => "ls",
            Self::ReadDocs => "read_docs",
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_focus: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_globs: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Agent {
    runner: Runner,
    model: String,
    prompt_file: PathBuf,
    review_focus: Option<String>,
    tools: Vec<Tool>,
    output: Output,
    timeout_seconds: Option<u32>,
}

#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "kebab-case")]
enum Builtin {
    AdrReview,
    PlanAlignment,
    LanguageGo,
    LanguageRust,
    LanguageJavascript,
    LanguagePython,
    Owasp,
    SecurityByDesign,
    PrivacyByDesign,
    FrameworkReact,
    Helm,
    GithubWorkflows,
    GroupFindings,
}

struct BuiltinDefinition {
    name: &'static str,
    title: &'static str,
    focus: &'static str,
    event: Event,
    prompt: &'static str,
    path_globs: &'static [&'static str],
}

pub const DUPLICATE_REVIEW: &str = "builtin:flag-duplicates";
pub const ADR_REVIEW: &str = "builtin:adr-review";

impl Builtin {
    const JAVASCRIPT_PATHS: &[&str] = &[
        "**/*.js", "**/*.jsx", "**/*.mjs", "**/*.cjs", "**/*.ts", "**/*.tsx", "**/*.mts",
        "**/*.cts",
    ];

    const ALL: [Self; 13] = [
        Self::AdrReview,
        Self::PlanAlignment,
        Self::LanguageGo,
        Self::LanguageRust,
        Self::LanguageJavascript,
        Self::LanguagePython,
        Self::Owasp,
        Self::SecurityByDesign,
        Self::PrivacyByDesign,
        Self::FrameworkReact,
        Self::Helm,
        Self::GithubWorkflows,
        Self::GroupFindings,
    ];

    fn definition(self) -> BuiltinDefinition {
        match self {
            Self::GroupFindings => BuiltinDefinition {
                name: DUPLICATE_REVIEW,
                title: "Group findings",
                focus: "Group and summarize reviewer findings by root cause",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/flag-duplicates.md"),
                path_globs: &[],
            },
            Self::AdrReview => BuiltinDefinition {
                name: ADR_REVIEW,
                title: "ADR review",
                focus: "Alignment with existing architecture decisions",
                event: Event::PlanSubmitted,
                prompt: include_str!("prompts/adr-review.md"),
                path_globs: &[],
            },
            Self::PlanAlignment => BuiltinDefinition {
                name: "builtin:plan-alignment",
                title: "Plan alignment",
                focus: "Whether the implementation meets the submitted plan’s requirements",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/plan-alignment.md"),
                path_globs: &[],
            },
            Self::LanguageGo => BuiltinDefinition {
                name: "builtin:language-go",
                title: "Go review",
                focus: "Go correctness, concurrency, error handling, and resource lifecycle",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/language-go.md"),
                path_globs: &["**/*.go"],
            },
            Self::LanguageRust => BuiltinDefinition {
                name: "builtin:language-rust",
                title: "Rust review",
                focus: "Rust correctness, ownership, error handling, and API contracts",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/language-rust.md"),
                path_globs: &["**/*.rs"],
            },
            Self::LanguageJavascript => BuiltinDefinition {
                name: "builtin:language-javascript",
                title: "JavaScript review",
                focus: "JavaScript and TypeScript correctness, runtime behavior, and async control flow",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/language-javascript.md"),
                path_globs: Self::JAVASCRIPT_PATHS,
            },
            Self::LanguagePython => BuiltinDefinition {
                name: "builtin:language-python",
                title: "Python review",
                focus: "Python runtime behavior, async and resource management, and stub accuracy",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/language-python.md"),
                path_globs: &["**/*.py", "**/*.pyi"],
            },
            Self::Owasp => BuiltinDefinition {
                name: "builtin:owasp",
                title: "OWASP review",
                focus: "Applicable OWASP web and API controls",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/owasp.md"),
                path_globs: &[],
            },
            Self::SecurityByDesign => BuiltinDefinition {
                name: "builtin:security-by-design",
                title: "Security by design",
                focus: "Trust boundaries, least privilege, isolation, secure defaults, and failure behavior",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/security-by-design.md"),
                path_globs: &[],
            },
            Self::PrivacyByDesign => BuiltinDefinition {
                name: "builtin:privacy-by-design",
                title: "Privacy by design",
                focus: "Personal data minimization, purpose, disclosure, retention, and deletion",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/privacy-by-design.md"),
                path_globs: &[],
            },
            Self::FrameworkReact => BuiltinDefinition {
                name: "builtin:framework-react",
                title: "React review",
                focus: "React components, hooks, state, rendering, and effects",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/framework-react.md"),
                path_globs: Self::JAVASCRIPT_PATHS,
            },
            Self::GithubWorkflows => BuiltinDefinition {
                name: "builtin:github-workflows",
                title: "GitHub Actions workflow review",
                focus: "GitHub Actions triggers, job behavior, permissions, and deployment safety",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/github-workflows.md"),
                path_globs: &[".github/workflows/**"],
            },
            Self::Helm => BuiltinDefinition {
                name: "builtin:helm",
                title: "Helm review",
                focus: "Helm templates, values, rendered manifests, and workload lifecycle",
                event: Event::RevisionSubmitted,
                prompt: include_str!("prompts/helm.md"),
                path_globs: &[
                    "**/Chart.yaml",
                    "**/Chart.lock",
                    "**/values.yaml",
                    "**/values.schema.json",
                    "**/values-*.yaml",
                    "**/values-*.yml",
                    "**/templates/**",
                    "**/.helmignore",
                ],
            },
        }
    }
}

pub fn builtin_title(name: &str) -> Option<&'static str> {
    Builtin::ALL
        .into_iter()
        .map(Builtin::definition)
        .find(|definition| definition.name == name)
        .map(|definition| definition.title)
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BuiltinSettings {
    enabled: Option<bool>,
    prompt_file: Option<PathBuf>,
    model: Option<String>,
    tools: Option<Vec<Tool>>,
    timeout_seconds: Option<u32>,
    path_globs: Option<Vec<String>>,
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
    #[serde(default)]
    workflow: crate::workflow::Settings,
    #[serde(default)]
    web: WebConfig,
    pi: Option<PathBuf>,
    pi_agent_dir: Option<PathBuf>,
    review_model: Option<String>,
    duplicate_review_model: Option<String>,
    max_concurrent_checks: Option<u32>,
    #[serde(default)]
    contextual_review: bool,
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
const DEFAULT_CHECK_TIMEOUT_SECONDS: u32 = 600;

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

#[derive(Debug, Default)]
pub struct FactoryConfig {
    pub agents: Option<Config>,
    pub web: WebConfig,
    pub workflow: crate::workflow::Config,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    private_repos: Vec<String>,
    pub lan_bind: Option<Ipv4Addr>,
    pub slack_webhook_file: Option<PathBuf>,
    pub oidc: Option<OidcConfig>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
    pub public_url: String,
}

impl OidcConfig {
    pub fn origin(&self) -> anyhow::Result<reqwest::Url> {
        let url = reqwest::Url::parse(&self.public_url).context("invalid web.oidc.public_url")?;
        ensure!(
            url.scheme() == "https"
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none(),
            "web.oidc.public_url must be an HTTPS origin"
        );
        Ok(url)
    }
}

impl WebConfig {
    pub fn allows_private_repo(&self, slug: &str) -> bool {
        self.private_repos
            .iter()
            .any(|repo| repo.eq_ignore_ascii_case(slug))
    }
}

impl FactoryConfig {
    pub fn discover(explicit: Option<&Path>, home: Option<&Path>) -> anyhow::Result<Self> {
        let path = match explicit {
            Some(path) => path.to_path_buf(),
            None => {
                let Some(home) = home.filter(|home| home.is_absolute()) else {
                    return Ok(Self::default());
                };
                let path = home.join(".config/software-factory/factory.toml");
                match fs::symlink_metadata(&path) {
                    Ok(_) => path,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Ok(Self::default());
                    }
                    Err(error) => {
                        return Err(error).with_context(|| format!("checking {}", path.display()));
                    }
                }
            }
        };
        Self::load(&path).with_context(|| format!("loading Factory config {}", path.display()))
    }

    fn load(path: &Path) -> anyhow::Result<Self> {
        ensure!(path.is_absolute(), "Factory config path must be absolute");
        let path = path.canonicalize().context("resolving Factory config")?;
        let dir = path
            .parent()
            .context("Factory config needs a parent directory")?;
        let mut file: File = toml::from_str(&fs::read_to_string(&path)?)?;
        let web = std::mem::take(&mut file.web);
        ensure!(
            web.private_repos
                .iter()
                .all(|repo| crate::git::github_slug(repo).is_some()),
            "web.private_repos must contain GitHub owner/repo names"
        );
        ensure!(
            web.lan_bind.is_none_or(|ip| ip.is_private()),
            "web.lan_bind must be a private LAN IPv4 address"
        );
        let workflow = crate::workflow::Config::load(std::mem::take(&mut file.workflow))?;
        Ok(Self {
            workflow,
            agents: Config::load(file, dir)?,
            web,
        })
    }
}

fn load_prompt(dir: &Path, file: &Path, name: &str) -> anyhow::Result<String> {
    let prompt_path = dir
        .join(file)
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
    Ok(prompt)
}

impl Config {
    fn load(mut file: File, dir: &Path) -> anyhow::Result<Option<Self>> {
        if file.workflows.is_empty() && file.pi.is_none() && file.pi_agent_dir.is_none() {
            return Ok(None);
        }
        let pi = file.pi.context("pi is required for agent reviews")?;
        let pi_agent_dir = file
            .pi_agent_dir
            .context("pi_agent_dir is required for agent reviews")?;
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
        let max_concurrent_checks = file.max_concurrent_checks.unwrap_or(5);
        ensure!(
            max_concurrent_checks > 0,
            "max_concurrent_checks must be positive"
        );
        let mut profiles = BTreeMap::new();
        for (name, agent) in file.agents {
            ensure!(
                !name.is_empty()
                    && name.len() <= 80
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                "invalid agent name: {name}"
            );
            let timeout_seconds = agent
                .timeout_seconds
                .unwrap_or(DEFAULT_CHECK_TIMEOUT_SECONDS);
            validate_settings(&name, &agent.model, timeout_seconds)?;
            ensure!(
                agent.review_focus.as_ref().is_none_or(|focus| {
                    !focus.trim().is_empty()
                        && focus.len() <= 256
                        && !focus.chars().any(char::is_control)
                }),
                "review_focus for {name} must be a nonempty single line of at most 256 bytes"
            );
            let prompt = load_prompt(dir, &agent.prompt_file, &name)?;
            profiles.insert(
                name,
                Profile {
                    runner: agent.runner,
                    model: agent.model,
                    tools: agent.tools,
                    output: agent.output,
                    timeout_seconds,
                    prompt,
                    review_focus: agent.review_focus,
                    path_globs: Vec::new(),
                },
            );
        }
        let mut builtin_agents = BTreeMap::new();
        let review_model = file
            .review_model
            .as_deref()
            .unwrap_or("anthropic/claude-sonnet-4-6");
        for builtin in Builtin::ALL {
            let BuiltinDefinition {
                name,
                event,
                prompt,
                focus,
                path_globs: globs,
                ..
            } = builtin.definition();
            let settings = file.builtin_agents.remove(&builtin).unwrap_or_default();
            let enabled = settings.enabled.unwrap_or(true);
            let grouping = builtin == Builtin::GroupFindings;
            let default_model = if grouping {
                file.duplicate_review_model
                    .as_deref()
                    .unwrap_or("openai-codex/gpt-6-luna")
            } else {
                review_model
            };
            let model = settings.model.unwrap_or_else(|| default_model.to_owned());
            let timeout_seconds = settings
                .timeout_seconds
                .unwrap_or(DEFAULT_CHECK_TIMEOUT_SECONDS);
            let prompt = match settings.prompt_file {
                Some(path) => load_prompt(dir, &path, name)?,
                None => prompt.to_owned(),
            };
            validate_settings(name, &model, timeout_seconds)?;
            let path_globs = settings
                .path_globs
                .unwrap_or_else(|| globs.iter().map(|glob| (*glob).to_owned()).collect());
            ensure!(
                path_globs.len() <= 32
                    && path_globs.iter().all(|glob| {
                        !glob.trim().is_empty()
                            && glob.len() <= 512
                            && !glob.starts_with('/')
                            && !glob.chars().any(char::is_control)
                            && !glob.split('/').any(|part| matches!(part, "." | ".."))
                    }),
                "invalid path_globs for {name}"
            );
            ensure!(
                !(event == Event::PlanSubmitted || grouping)
                    || (path_globs.is_empty() && settings.tools.as_ref().is_none_or(Vec::is_empty)),
                "workflow for {name} requires empty tools and path_globs"
            );
            builtin_agents.insert(name, (event, enabled));
            profiles.insert(
                name.to_owned(),
                Profile {
                    runner: Runner::Pi,
                    model,
                    tools: settings.tools.unwrap_or_else(|| {
                        if event == Event::PlanSubmitted || grouping {
                            return Vec::new();
                        }
                        let mut tools = vec![Tool::Read, Tool::Grep, Tool::Find, Tool::Ls];
                        if matches!(
                            builtin,
                            Builtin::LanguageJavascript | Builtin::FrameworkReact
                        ) {
                            tools.push(Tool::ReadDocs);
                        }
                        tools
                    }),
                    output: Output::ReviewFindings,
                    timeout_seconds,
                    prompt,
                    review_focus: Some(focus.to_owned()),
                    path_globs,
                },
            );
        }
        let mut workflows = Vec::new();
        let mut matches = BTreeSet::new();
        let mut scoped = BTreeSet::new();
        for rule in file.workflows {
            let profile = profiles
                .get(&rule.agent)
                .with_context(|| format!("unknown agent: {}", rule.agent))?
                .clone();
            if let Some(&(event, enabled)) = builtin_agents.get(rule.agent.as_str()) {
                ensure!(
                    rule.on == event || rule.agent == DUPLICATE_REVIEW,
                    "{} requires {event:?}",
                    rule.agent
                );
                if !enabled {
                    continue;
                }
                scoped.insert((rule.agent.clone(), rule.on));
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
                    let selector = repository_selector(&value)?;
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
        for (name, (event, enabled)) in builtin_agents {
            let events = if name == DUPLICATE_REVIEW {
                &[event, Event::PlanSubmitted][..]
            } else {
                std::slice::from_ref(&event)
            };
            for &event in events {
                if enabled && !scoped.contains(&(name.to_owned(), event)) {
                    workflows.push(Workflow {
                        event,
                        agent: name.to_owned(),
                        profile: profiles
                            .get(name)
                            .context("missing built-in profile")?
                            .clone(),
                        repositories: Vec::new(),
                        adr_paths: Vec::new(),
                    });
                }
            }
        }
        validate_settings("publication-report", review_model, 180)?;
        let publication_report = Profile {
            runner: Runner::Pi,
            model: review_model.to_owned(),
            tools: Vec::new(),
            output: Output::ReviewFindings,
            timeout_seconds: 180,
            prompt: include_str!("prompts/publication-report.md").into(),
            review_focus: None,
            path_globs: Vec::new(),
        };
        let finding_explanation = Profile {
            timeout_seconds: 60,
            prompt: include_str!("prompts/explain-finding.md").into(),
            ..publication_report.clone()
        };
        Ok(Some(Self {
            pi,
            pi_agent_dir,
            credential_env: file.credential_env,
            max_concurrent_checks,
            contextual_review: file.contextual_review,
            workflows,
            publication_report,
            finding_explanation,
        }))
    }
}

pub fn repository_selector(value: &str) -> anyhow::Result<Repository> {
    Ok(if let Some(slug) = value.strip_prefix("github:") {
        Repository::Github(
            crate::git::github_slug(slug)
                .with_context(|| format!("invalid GitHub repository selector: {value}"))?,
        )
    } else {
        let root = Path::new(&value);
        ensure!(
            root.is_absolute(),
            "expected an absolute checkout path or github:owner/repo: {value}"
        );
        Repository::Local(
            crate::git::common_dir(root)
                .with_context(|| format!("resolving Git directory for {}", root.display()))?,
        )
    })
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
    fn review_checks_default_to_ten_minutes() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let pi = dir.path().join("pi");
        fs::write(&pi, "")?;
        fs::write(dir.path().join("review.md"), "Review the snapshot.")?;
        let path = dir.path().join("factory.toml");
        fs::write(
            &path,
            format!(
                r#"
pi = {pi:?}
pi_agent_dir = {:?}
[agents.custom]
runner = "pi"
model = "fixture/reviewer"
prompt_file = "review.md"
tools = []
output = "review-findings"
[[workflows]]
on = "plan.submitted"
agent = "custom"
repositories = ["github:example/repo"]
"#,
                dir.path()
            ),
        )?;
        let config = FactoryConfig::discover(Some(&path), None)?
            .agents
            .context("missing config")?;
        for name in [
            "custom",
            ADR_REVIEW,
            "builtin:plan-alignment",
            DUPLICATE_REVIEW,
        ] {
            assert!(
                config
                    .workflows
                    .iter()
                    .any(|workflow| workflow.agent == name)
            );
        }
        for workflow in config.workflows {
            assert_eq!(workflow.profile.timeout_seconds, 600, "{}", workflow.agent);
        }
        Ok(())
    }

    #[test]
    fn builtin_overrides_disable_and_scope_defaults() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let pi = dir.path().join("pi");
        fs::write(&pi, "")?;
        fs::write(dir.path().join("group.md"), "Customized grouping prompt.")?;
        let path = dir.path().join("factory.toml");
        fs::write(
            &path,
            format!(
                r#"
pi = {pi:?}
pi_agent_dir = {:?}
review_model = "fixture/shared"
max_concurrent_checks = 2
duplicate_review_model = "fixture/legacy"
[builtin_agents.group-findings]
model = "fixture/grouping"
timeout_seconds = 22
prompt_file = "group.md"
[builtin_agents.language-go]
enabled = false
[builtin_agents.helm]
enabled = false
[builtin_agents.language-rust]
timeout_seconds = 42
path_globs = ["crates/**/*.rs"]
[[workflows]]
on = "revision.submitted"
agent = "builtin:language-rust"
repositories = ["github:example/repo"]
[[workflows]]
on = "revision.submitted"
agent = "builtin:flag-duplicates"
repositories = ["github:example/grouped"]
"#,
                dir.path()
            ),
        )?;
        let config = FactoryConfig::discover(Some(&path), None)?
            .agents
            .context("missing config")?;
        assert_eq!(config.max_concurrent_checks, 2);
        assert_eq!(config.workflows.len(), 12);
        assert!(
            config
                .workflows
                .iter()
                .any(|workflow| workflow.agent == DUPLICATE_REVIEW
                    && workflow.event == Event::PlanSubmitted
                    && workflow.repositories.is_empty())
        );
        let grouping = config
            .workflows
            .iter()
            .find(|workflow| workflow.agent == DUPLICATE_REVIEW)
            .context("missing grouping")?;
        assert_eq!(grouping.profile.model, "fixture/grouping");
        assert_eq!(grouping.profile.timeout_seconds, 22);
        assert_eq!(grouping.profile.prompt, "Customized grouping prompt.");
        assert!(grouping.profile.tools.is_empty());
        assert_eq!(
            grouping.repositories,
            [Repository::Github("example/grouped".into())]
        );
        let contents = fs::read_to_string(&path)?;
        fs::write(
            &path,
            contents.replace(
                "[builtin_agents.group-findings]",
                "[builtin_agents.group-findings]\nenabled = false",
            ),
        )?;
        let disabled = FactoryConfig::discover(Some(&path), None)?
            .agents
            .context("missing config")?;
        assert!(
            !disabled
                .workflows
                .iter()
                .any(|workflow| workflow.agent == DUPLICATE_REVIEW)
        );
        let adr = config
            .workflows
            .iter()
            .find(|workflow| workflow.agent == ADR_REVIEW)
            .context("missing ADR review")?;
        assert_eq!(adr.event, Event::PlanSubmitted);
        assert!(adr.repositories.is_empty());
        assert!(adr.profile.tools.is_empty());
        let rust = &config.workflows[0];
        assert_eq!(rust.agent, "builtin:language-rust");
        assert_eq!(rust.profile.timeout_seconds, 42);
        assert_eq!(rust.profile.model, "fixture/shared");
        assert_eq!(rust.profile.tools.len(), 4);
        assert_eq!(rust.profile.path_globs, ["crates/**/*.rs"]);
        assert_eq!(
            rust.repositories,
            [Repository::Github("example/repo".into())]
        );
        assert!(
            config
                .workflows
                .iter()
                .any(|workflow| workflow.agent == "builtin:plan-alignment"
                    && workflow.repositories.is_empty())
        );
        for name in ["builtin:language-javascript", "builtin:framework-react"] {
            let workflow = config
                .workflows
                .iter()
                .find(|workflow| workflow.agent == name)
                .context("missing built-in workflow")?;
            assert_eq!(workflow.event, Event::RevisionSubmitted);
            assert!(workflow.repositories.is_empty());
            assert_eq!(workflow.profile.path_globs, Builtin::JAVASCRIPT_PATHS);
            assert!(
                workflow
                    .profile
                    .tools
                    .iter()
                    .any(|tool| matches!(tool, Tool::ReadDocs))
            );
        }
        Ok(())
    }

    #[test]
    fn reads_web_allowlist_without_agent_configuration() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("factory.toml");
        fs::write(
            &path,
            "[web]\nprivate_repos = [\"Owner/Repo\", \"owner/another\"]\n",
        )?;
        let config = FactoryConfig::discover(Some(&path), None)?;
        assert!(config.agents.is_none());
        assert!(config.web.allows_private_repo("owner/repo"));
        assert!(config.web.allows_private_repo("owner/another"));
        assert!(!config.web.allows_private_repo("owner/repo-fork"));
        fs::write(&path, "[web]\nprivate_repos = [\"owner/*\"]\n")?;
        assert!(FactoryConfig::discover(Some(&path), None).is_err());
        Ok(())
    }

    #[test]
    fn discovers_default_config_and_honors_explicit_override() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let default = home.path().join(".config/software-factory/factory.toml");
        assert!(
            FactoryConfig::discover(None, Some(home.path()))?
                .agents
                .is_none()
        );
        assert!(FactoryConfig::discover(Some(&default), Some(home.path())).is_err());
        fs::create_dir_all(default.parent().context("missing config directory")?)?;
        fs::write(&default, "# no workflows")?;
        assert!(
            FactoryConfig::discover(None, Some(home.path()))?
                .agents
                .is_none()
        );
        fs::write(&default, "bad config")?;
        assert!(FactoryConfig::discover(None, Some(home.path())).is_err());
        let other = home.path().join("other.toml");
        fs::write(&other, "workflows = []")?;
        assert!(
            FactoryConfig::discover(Some(&other), Some(home.path()))?
                .agents
                .is_none()
        );
        Ok(())
    }
}
