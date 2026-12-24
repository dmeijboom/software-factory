use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use reqwest::{Url, blocking::Client};
use serde::Deserialize;
use serde_json::{Value, json};

const FABRO: &str = "https://fabro.brainhive.nl";
const VIEWER: &str = "https://factory.apps.brain.hive";
const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Parser)]
#[command(about = "Submit pinned Kaneo work to Fabro")]
struct Cli {
    #[arg(
        long,
        global = true,
        env = "FABRO_TOKEN_FILE",
        default_value = "/home/dmeijboom/git/github.com/dmeijboom/agents/.devenv/state/factory/fabro-api-token"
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
        /// Immutable Fabro workflow-version ID registered for plan-and-review.
        #[arg(long, env = "FACTORY_WORKFLOW_VERSION", value_parser = workflow_version)]
        workflow_version: String,
        /// Fabro environment ID of the clone-capable review runner.
        #[arg(long, env = "FACTORY_FABRO_ENVIRONMENT")]
        environment: String,
        #[arg(long, env = "FACTORY_KANEO_WORKSPACE_ID", value_parser = scope_id)]
        kaneo_workspace_id: String,
        #[arg(long, env = "FACTORY_KANEO_PROJECT_ID", value_parser = scope_id)]
        kaneo_project_id: String,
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

fn scope_id(value: &str) -> Result<String, String> {
    if !value.is_empty() && value.len() <= 128 && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        Ok(value.into())
    } else {
        Err("Expected an exact Kaneo scope ID".into())
    }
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

fn workflow_version(value: &str) -> Result<String, String> {
    if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(value.to_ascii_lowercase())
    } else {
        Err("Expected a 64-digit Fabro workflow-version ID".into())
    }
}

fn default_branch(repo: &str) -> Result<String> {
    let output = Command::new("gh")
        .args([
            "api",
            "--hostname",
            "github.com",
            &format!("repos/{repo}"),
            "--jq",
            ".default_branch",
        ])
        .env("GH_PROMPT_DISABLED", "1")
        .stderr(Stdio::inherit())
        .output()
        .context("Read the GitHub default branch")?;
    ensure!(
        output.status.success(),
        "Could not read the default branch of {repo}"
    );
    let branch = std::str::from_utf8(&output.stdout)?.trim();
    ensure!(
        !branch.is_empty()
            && branch != "null"
            && Command::new("git")
                .args(["check-ref-format", &format!("refs/heads/{branch}")])
                .status()?
                .success(),
        "GitHub did not return a valid default branch"
    );
    Ok(branch.into())
}

fn intent(
    version: &str,
    environment: &str,
    ticket: &str,
    repo: &str,
    branch: &str,
    tag: Option<&str>,
    commit: &str,
) -> Value {
    let mut target = json!({"kind": "git", "repo": repo, "branch": branch, "sha": commit});
    if let Some(tag) = tag {
        target["tag"] = json!(tag);
    }
    json!({
        "workflow_version_id": version,
        "environment_id": environment,
        "goal": ticket,
        "target": target,
        "args": {"inputs": {"ticket_id": ticket}, "auto_approve": false, "dry_run": false},
    })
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

    fn create(&self, intent: &Value) -> Result<String> {
        let response = self
            .http
            .post(self.origin.join("api/v1/runs")?)
            .bearer_auth(&self.token)
            .json(intent)
            .send()?
            .error_for_status()?;
        ensure!(
            response.status() == reqwest::StatusCode::CREATED,
            "Expected Fabro to create a submitted run, got {}",
            response.status()
        );
        let created: Created = response.json()?;
        ensure!(
            created.id.len() == 26
                && matches!(created.id.as_bytes()[0], b'0'..=b'7')
                && created.id.bytes().all(|b| ALPHABET.contains(&b)),
            "Fabro returned an invalid run ID; not starting it"
        );
        Ok(created.id)
    }

    fn start(&self, id: &str) -> Result<()> {
        let response = self
            .http
            .post(self.origin.join(&format!("api/v1/runs/{id}/start"))?)
            .bearer_auth(&self.token)
            .json(&json!({}))
            .send()?
            .error_for_status()?;
        let started: Created = response.json()?;
        ensure!(
            started.id == id,
            "Fabro returned a different run ID after start"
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
        workflow_version,
        environment,
        kaneo_workspace_id,
        kaneo_project_id,
    } = command;
    validate_target(&ticket, &repo, &reference)?;
    ensure!(
        !environment.trim().is_empty(),
        "Expected a Fabro environment ID"
    );
    let api = Api::new(origin, load_token(&token_file)?)?;
    let commit = resolve_commit(&repo, &reference)?;
    let branch = match reference.strip_prefix("refs/heads/") {
        Some(branch) => branch.to_owned(),
        None => default_branch(&repo)?,
    };
    let mut intent = intent(
        &workflow_version,
        &environment,
        &ticket,
        &repo,
        &branch,
        reference.strip_prefix("refs/tags/"),
        &commit,
    );
    intent["args"]["inputs"]["pinned_sha"] = json!(commit);
    intent["args"]["inputs"]["kaneo_workspace_id"] = json!(kaneo_workspace_id);
    intent["args"]["inputs"]["kaneo_project_id"] = json!(kaneo_project_id);
    eprintln!("{ticket}: {repo} {reference} pinned to {commit} (working branch: {branch})");
    let id = api.create(&intent).with_context(|| format!(
        "Check the Fabro run list for {ticket} at {commit} before retrying an uncertain submission"
    ))?;
    let fabro_run = api.origin.join(&format!("runs/{id}"))?;
    eprintln!("Fabro run ID: {id}\nFabro: {fabro_run}");
    api.start(&id)
        .with_context(|| format!("Check {fabro_run} before retrying; do not submit a duplicate"))?;
    println!("Queued {id}\nFactory: {VIEWER}/runs/{id}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    const VERSION: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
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
                "refs/heads/main",
                "--workflow-version",
                VERSION,
                "--environment",
                "factory-docker",
                "--kaneo-workspace-id",
                "workspace-1",
                "--kaneo-project-id",
                "project-1"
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
        assert_eq!(
            workflow_version(&VERSION.to_uppercase()),
            Ok(VERSION.into())
        );
        assert!(workflow_version(SHA).is_err());
        Ok(())
    }

    #[test]
    fn intent_names_the_version_and_pins_the_exact_commit() {
        for (branch, tag) in [("topic/main", None), ("main", Some("v1"))] {
            let payload = intent(
                VERSION,
                "factory-docker",
                "GS-12",
                "owner/repo",
                branch,
                tag,
                SHA,
            );
            let mut target = json!({"kind":"git", "repo":"owner/repo", "branch":branch, "sha":SHA});
            if let Some(tag) = tag {
                target["tag"] = json!(tag);
            }
            assert_eq!(
                payload,
                json!({"workflow_version_id":VERSION, "environment_id":"factory-docker", "goal":"GS-12",
               "target":target, "args":{"inputs":{"ticket_id":"GS-12"},"auto_approve":false,"dry_run":false}})
            );
        }
    }

    #[test]
    fn fabro_starts_only_the_valid_server_assigned_run() -> Result<()> {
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
                    if matching_id { ID } else { "../../another-run" },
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
                        ensure!(
                            serde_json::from_slice::<Value>(&body)?["workflow_version_id"]
                                == VERSION
                        );
                    }
                    let response = json!({"id": response_id}).to_string();
                    let status = if request == "POST /api/v1/runs" {
                        "201 Created"
                    } else {
                        "200 OK"
                    };
                    write!(
                        socket,
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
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
            let result = api
                .create(&intent(
                    VERSION,
                    "factory-docker",
                    "GS-12",
                    "owner/repo",
                    "main",
                    None,
                    SHA,
                ))
                .and_then(|id| api.start(&id));
            assert_eq!(result.is_ok(), matching_id);
            server
                .join()
                .map_err(|_| anyhow::anyhow!("Test server panicked"))??;
        }
        Ok(())
    }
}
