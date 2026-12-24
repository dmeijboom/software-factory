use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use reqwest::{Url, blocking::Client};
use serde::Deserialize;
use serde_json::{Value, json};

const FABRO: &str = "https://fabro.brainhive.nl";
const VIEWER: &str = "https://factory.apps.brain.hive";
const GRAPH: &str = "plan-and-review.fabro";
const CONFIG: &str = "plan-and-review.toml";
const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Parser)]
#[command(about = "Submit pinned Kaneo work to Fabro")]
struct Cli {
    #[arg(
        long,
        global = true,
        env = "FABRO_TOKEN_FILE",
        default_value = "/home/dmeijboom/git/github.com/dmeijboom/agents/.devenv/state/factory-next/fabro-api-token"
    )]
    token_file: PathBuf,
    #[arg(long, global = true, env = "FABRO_ORIGIN", default_value = FABRO)]
    origin: Url,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Resolve a GitHub ref, submit a new run, and start it in Fabro.
    Submit {
        /// Exact Kaneo ticket key (for example GS-12).
        #[arg(long)]
        ticket: String,
        /// GitHub repository as OWNER/REPO.
        #[arg(long)]
        repo: String,
        /// Canonical refs/heads/…, refs/tags/…, or a full commit SHA.
        #[arg(long = "ref")]
        reference: String,
    },
}

fn load_token(path: &Path) -> Result<String> {
    let contents = fs::read_to_string(path).with_context(|| {
        format!(
            "Read Fabro token file {} (set FABRO_TOKEN_FILE or --token-file)",
            path.display()
        )
    })?;
    let token = contents.trim();
    ensure!(
        token.strip_prefix("fabro_dev_").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        }),
        "Invalid Fabro dev token"
    );
    Ok(token.into())
}

fn sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn validate_target(ticket: &str, repo: &str, reference: &str) -> Result<()> {
    ensure!(
        ticket.len() <= 64
            && ticket.rsplit_once('-').is_some_and(|(key, number)| {
                !key.is_empty()
                    && key.bytes().all(|b| {
                        b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                    })
                    && !number.is_empty()
                    && number.bytes().all(|b| b.is_ascii_digit())
            }),
        "Expected an exact Kaneo ticket key, e.g. GS-12"
    );
    ensure!(
        repo.split_once('/').is_some_and(|(owner, name)| {
            [owner, name].into_iter().all(|part| {
                !part.is_empty()
                    && !matches!(part, "." | "..")
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            })
        }),
        "Expected a GitHub OWNER/REPO"
    );
    if !sha(reference) {
        ensure!(
            ["refs/heads/", "refs/tags/"].iter().any(|prefix| reference
                .strip_prefix(prefix)
                .is_some_and(|name| !name.is_empty()))
                && Command::new("git")
                    .args(["check-ref-format", reference])
                    .status()
                    .context("Run git check-ref-format")?
                    .success(),
            "Expected refs/heads/…, refs/tags/…, or a full lowercase commit SHA"
        );
    }
    Ok(())
}

fn github_endpoint(repo: &str, reference: &str) -> Result<String> {
    let mut url = Url::parse(&format!("https://api.github.com/repos/{repo}/commits"))?;
    url.path_segments_mut()
        .map_err(|()| anyhow::anyhow!("Invalid GitHub API URL"))?
        .extend(
            reference
                .strip_prefix("refs/")
                .unwrap_or(reference)
                .split('/'),
        );
    Ok(url.path().trim_start_matches('/').into())
}

fn resolve_commit(repo: &str, reference: &str) -> Result<String> {
    let output = Command::new("gh")
        .args([
            "api",
            "--hostname",
            "github.com",
            &github_endpoint(repo, reference)?,
            "--jq",
            ".sha",
        ])
        .env("GH_PROMPT_DISABLED", "1")
        .stderr(Stdio::inherit())
        .output()
        .context("Run the authenticated GitHub CLI (gh)")?;
    ensure!(
        output.status.success(),
        "Could not resolve {repo} {reference} on GitHub"
    );
    let commit = std::str::from_utf8(&output.stdout)?.trim();
    ensure!(
        sha(commit) && (!sha(reference) || reference == commit),
        "GitHub did not return the expected full commit SHA"
    );
    Ok(commit.into())
}

fn run_id() -> Result<String> {
    let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let bits = (time << 80) | (rand::random::<u128>() & ((1 << 80) - 1));
    Ok((0..26)
        .rev()
        .map(|digit| char::from(ALPHABET[((bits >> (digit * 5)) & 31) as usize]))
        .collect())
}

#[derive(Deserialize)]
struct Bundle {
    graph: String,
    config: String,
    prompts: std::collections::BTreeMap<String, String>,
}

impl Bundle {
    #[cfg(feature = "embedded-workflow")]
    fn embedded() -> Result<Self> {
        let bytes = include_bytes!(env!("FACTORY_SUBMIT_BUNDLE_GZ"));
        Ok(serde_json::from_reader(flate2::read::GzDecoder::new(
            bytes.as_slice(),
        ))?)
    }

    #[cfg(not(feature = "embedded-workflow"))]
    fn embedded() -> Result<Self> {
        anyhow::bail!(
            "This build has no workflow bundle; use the Factory release package (.#factory)"
        )
    }

    fn manifest(
        &self,
        id: &str,
        ticket: &str,
        repo: &str,
        reference: &str,
        commit: &str,
    ) -> Result<Value> {
        let origin = format!("https://github.com/{repo}");
        let mut config: toml::Value = toml::from_str(&self.config)?;
        let vars = config
            .get_mut("run")
            .and_then(|run| run.get_mut("environment"))
            .and_then(|environment| environment.get_mut("env"))
            .and_then(toml::Value::as_table_mut)
            .context("Embedded workflow has no run.environment.env table")?;
        for (key, value) in [
            ("FACTORY_GIT_URL", origin.as_str()),
            ("FACTORY_GIT_REF", reference),
            ("FACTORY_GIT_SHA", commit),
            ("FACTORY_TICKET_ID", ticket),
        ] {
            let entry = vars
                .get_mut(key)
                .with_context(|| format!("Embedded workflow is missing {key}"))?;
            ensure!(
                entry.as_str() == Some(""),
                "Embedded workflow has a nonempty {key}"
            );
            *entry = toml::Value::String(value.into());
        }
        let files: serde_json::Map<String, Value> = self.prompts.iter().map(|(name, contents)| {
            (name.clone(), json!({"content": contents, "ref": {"type": "file_inline", "original": name, "from": GRAPH}}))
        }).collect();
        Ok(json!({
            "version": 1,
            "run_id": id,
            "cwd": format!("/var/lib/fabro/workspaces/{id}"),
            "git": {"origin_url": origin, "sha": commit, "dirty": "clean", "push_outcome": {"type": "not_attempted"},
                    "branch": reference.strip_prefix("refs/heads/").unwrap_or("HEAD")},
            "goal": {"type": "value", "text": ticket},
            "target": {"identifier": CONFIG, "path": GRAPH},
            "workflows": {(GRAPH): {"source": self.graph, "config": {"path": CONFIG, "source": toml::to_string(&config)?}, "files": files}},
        }))
    }
}

struct Api {
    http: Client,
    origin: Url,
    token: String,
}

#[derive(Deserialize)]
struct Created {
    id: String,
}

impl Api {
    fn new(origin: Url, token: String) -> Result<Self> {
        ensure!(
            origin.scheme() == "https"
                && origin.host().is_some()
                && origin.path() == "/"
                && origin.username().is_empty()
                && origin.password().is_none()
                && origin.query().is_none()
                && origin.fragment().is_none(),
            "Fabro origin must be an HTTPS origin"
        );
        Ok(Self {
            http: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(30))
                .build()?,
            origin,
            token,
        })
    }

    fn submit(&self, id: &str, manifest: &Value) -> Result<()> {
        let created: Created = self
            .http
            .post(self.origin.join("api/v1/runs")?)
            .bearer_auth(&self.token)
            .json(manifest)
            .send()?
            .error_for_status()?
            .json()?;
        ensure!(
            created.id == id,
            "Fabro returned a different run ID; not starting it"
        );
        let response = self
            .http
            .post(self.origin.join(&format!("api/v1/runs/{id}/start"))?)
            .bearer_auth(&self.token)
            .json(&json!({}))
            .send()?
            .error_for_status()?;
        ensure!(
            response.status().is_success(),
            "Fabro start returned {}",
            response.status()
        );
        Ok(())
    }
}

fn main() -> Result<()> {
    let Cli {
        token_file,
        origin,
        command,
    } = Cli::parse();
    let Action::Submit {
        ticket,
        repo,
        reference,
    } = command;
    validate_target(&ticket, &repo, &reference)?;
    let api = Api::new(origin, load_token(&token_file)?)?;
    let bundle = Bundle::embedded()?;
    let commit = resolve_commit(&repo, &reference)?;
    let id = run_id()?;
    let manifest = bundle.manifest(&id, &ticket, &repo, &reference, &commit)?;
    let fabro_run = api.origin.join(&format!("runs/{id}"))?;
    eprintln!(
        "{ticket}: {repo} {reference} pinned to {commit}\nFabro run ID: {id}\nFabro: {fabro_run}"
    );
    api.submit(&id, &manifest)
        .with_context(|| format!("Check {fabro_run} before retrying; do not submit a duplicate"))?;
    println!("Queued {id}\nFactory Next: {VIEWER}/runs/{id}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn submit_requires_named_flags() {
        assert!(
            Cli::try_parse_from([
                "factory",
                "submit",
                "--ticket",
                "GS-12",
                "--repo",
                "owner/repo",
                "--ref",
                "refs/heads/main"
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "factory",
                "submit",
                "GS-12",
                "owner/repo",
                "refs/heads/main"
            ])
            .is_err()
        );
        assert!(Cli::try_parse_from(["factory", "status", ID]).is_err());
    }

    #[test]
    fn accepts_only_explicit_targets() -> Result<()> {
        for (ticket, repo, reference, valid) in [
            ("GS-12", "brainhivenl/blogfront", "refs/heads/main", true),
            ("GS-12", "brainhivenl/blogfront", "refs/tags/v1", true),
            ("GS-12", "brainhivenl/blogfront", SHA, true),
            ("GS-12", "brainhivenl/blogfront", "main", false),
            ("GS-12", "brainhivenl/../blogfront", SHA, false),
            (
                "GS-12",
                "brainhivenl/blogfront",
                "refs/heads/main^{commit}",
                false,
            ),
            ("GS-12\n", "brainhivenl/blogfront", SHA, false),
        ] {
            assert_eq!(validate_target(ticket, repo, reference).is_ok(), valid);
        }
        assert_eq!(
            github_endpoint("owner/repo", "refs/heads/topic/#42")?,
            "repos/owner/repo/commits/heads/topic/%2342"
        );
        let id = run_id()?;
        assert_eq!(id.len(), 26);
        assert!(matches!(id.as_bytes().first(), Some(b'0'..=b'7')));
        assert!(id.bytes().all(|b| ALPHABET.contains(&b)));
        assert_ne!(run_id()?, run_id()?);
        Ok(())
    }

    #[test]
    fn manifest_carries_one_pin_and_full_workflow() -> Result<()> {
        let bundle = Bundle {
            graph: "test graph".into(),
            config: "[run.environment.env]\nFACTORY_GIT_URL = \"\"\nFACTORY_GIT_REF = \"\"\nFACTORY_GIT_SHA = \"\"\nFACTORY_TICKET_ID = \"\"".into(),
            prompts: [("find-ticket.md".into(), "test prompt".into())].into(),
        };
        let manifest = bundle.manifest(
            ID,
            "GS-12",
            "brainhivenl/blogfront",
            "refs/heads/topic/main",
            SHA,
        )?;
        assert_eq!(manifest["git"]["sha"], SHA);
        assert_eq!(manifest["git"]["branch"], "topic/main");
        assert_eq!(manifest["goal"]["text"], "GS-12");
        let workflow = &manifest["workflows"][GRAPH];
        assert_eq!(
            workflow["files"]["find-ticket.md"]["content"],
            "test prompt"
        );
        let config: toml::Value = toml::from_str(
            workflow["config"]["source"]
                .as_str()
                .context("missing config")?,
        )?;
        let vars = &config["run"]["environment"]["env"];
        assert_eq!(
            vars["FACTORY_GIT_URL"].as_str(),
            manifest["git"]["origin_url"].as_str()
        );
        assert_eq!(vars["FACTORY_GIT_SHA"].as_str(), Some(SHA));
        assert_eq!(
            vars["FACTORY_GIT_REF"].as_str(),
            Some("refs/heads/topic/main")
        );
        assert_eq!(vars["FACTORY_TICKET_ID"].as_str(), Some("GS-12"));
        Ok(())
    }

    #[cfg(feature = "embedded-workflow")]
    #[test]
    fn embedded_release_contains_runnable_graph_and_prompts() -> Result<()> {
        let bundle = Bundle::embedded()?;
        assert!(bundle.graph.contains("digraph PlanAndReview"));
        for name in [
            "find-ticket.md",
            "draft-plan.md",
            "implement.md",
            "publish-pr.md",
            "pr-ci.md",
        ] {
            assert!(
                bundle
                    .prompts
                    .get(name)
                    .is_some_and(|prompt| !prompt.is_empty())
            );
        }
        bundle.manifest(ID, "GS-12", "owner/repo", "refs/heads/main", SHA)?;
        Ok(())
    }

    #[test]
    fn fabro_checks_created_id_before_starting() -> Result<()> {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            thread,
        };

        for matching_id in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let origin = Url::parse(&format!("http://{}/", listener.local_addr()?))?;
            let server = thread::spawn(move || -> Result<()> {
                let mut expected = vec![(
                    "POST /api/v1/runs".to_owned(),
                    if matching_id { ID } else { "another-id" },
                )];
                if matching_id {
                    expected.push((format!("POST /api/v1/runs/{ID}/start"), ID));
                }
                for (request, response_id) in expected {
                    let (mut socket, _) = listener.accept()?;
                    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
                    let mut reader = BufReader::new(&mut socket);
                    let mut line = String::new();
                    reader.read_line(&mut line)?;
                    ensure!(
                        line.trim_end() == format!("{request} HTTP/1.1"),
                        "Unexpected request: {line}"
                    );
                    let mut length = 0;
                    let mut authorized = false;
                    loop {
                        line.clear();
                        ensure!(reader.read_line(&mut line)? > 0, "Incomplete request");
                        if line == "\r\n" {
                            break;
                        }
                        let header = line.to_ascii_lowercase();
                        if let Some(value) = header.strip_prefix("content-length:") {
                            length = value.trim().parse()?;
                        }
                        authorized |=
                            header.trim_end() == "authorization: bearer fabro_dev_fixture";
                    }
                    ensure!(authorized, "Missing authorization");
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body)?;
                    if request == "POST /api/v1/runs" {
                        ensure!(serde_json::from_slice::<Value>(&body)?["run_id"] == ID);
                    }
                    let response = json!({"id": response_id}).to_string();
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                        response.len()
                    )?;
                }
                Ok(())
            });
            assert!(Api::new(origin.clone(), "fabro_dev_fixture".into()).is_err());
            let api = Api {
                http: Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(3))
                    .build()?,
                origin,
                token: "fabro_dev_fixture".into(),
            };
            let result = api.submit(ID, &json!({"run_id": ID}));
            assert_eq!(result.is_ok(), matching_id);
            server
                .join()
                .map_err(|_| anyhow::anyhow!("Test server panicked"))??;
        }
        Ok(())
    }
}
