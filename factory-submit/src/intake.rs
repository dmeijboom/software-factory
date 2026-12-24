use std::{
    io::Read,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Api;

const SNAPSHOT_PATH: &str = "review-evidence/ticket.json";
const MAX_PAYLOAD: usize = 72 * 1024;
const INTAKE_TIMEOUT: Duration = Duration::from_secs(8 * 60);

#[derive(clap::Args)]
pub(super) struct Intake {
    /// Immutable version of the internal Kaneo intake workflow.
    #[arg(long = "intake-workflow-version", env = "FACTORY_INTAKE_WORKFLOW_VERSION", value_parser = crate::workflow_version)]
    version: String,
    #[arg(long, env = "FACTORY_KANEO_WORKSPACE_ID", value_parser = scope_id)]
    kaneo_workspace_id: String,
    #[arg(long, env = "FACTORY_KANEO_PROJECT_ID", value_parser = scope_id)]
    kaneo_project_id: String,
}

fn scope_id(value: &str) -> Result<String, String> {
    if !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        Ok(value.into())
    } else {
        Err("Expected an exact Kaneo scope ID".into())
    }
}

#[derive(Deserialize)]
struct Run {
    lifecycle: Lifecycle,
}
#[derive(Deserialize)]
struct Lifecycle {
    status: Status,
}
#[derive(Deserialize)]
struct Status {
    kind: String,
}
#[derive(Deserialize)]
struct List<T> {
    data: Vec<T>,
}
#[derive(Deserialize)]
struct Stage {
    id: String,
    node_id: String,
    status: String,
}
#[derive(Deserialize)]
struct Artifact {
    stage_id: String,
    relative_path: String,
    retry: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    schema_version: u32,
    ticket_id: String,
    title: String,
    description: String,
}

fn payload(bytes: &[u8], expected: &str) -> Result<String> {
    ensure!(
        bytes.len() <= MAX_PAYLOAD,
        "Kaneo snapshot is too large to hand off"
    );
    let ticket: Ticket = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Kaneo returned an invalid ticket snapshot"))?;
    ensure!(
        ticket.schema_version == 1 && ticket.ticket_id == expected,
        "Kaneo snapshot did not match the requested ticket"
    );
    ensure!(
        !ticket.title.trim().is_empty()
            && !ticket.description.trim().is_empty()
            && ticket.title.len() + ticket.description.len() <= 64 * 1024,
        "Kaneo snapshot must contain a title and description (up to 64 KiB combined)"
    );
    Ok(STANDARD.encode(bytes))
}

fn intent(intake: &Intake, environment: &str, ticket: &str) -> Value {
    json!({
        "workflow_version_id": intake.version,
        "environment_id": environment,
        "title": format!("Ticket intake for {ticket}"),
        "goal": ticket,
        "target": {"kind": "none"},
        "args": {"inputs": {
            "ticket_id": ticket,
            "kaneo_workspace_id": intake.kaneo_workspace_id,
            "kaneo_project_id": intake.kaneo_project_id,
        }, "auto_approve": false, "dry_run": false},
    })
}

pub(super) fn acquire(
    api: &Api,
    intake: &Intake,
    plan_version: &str,
    environment: &str,
    ticket: &str,
) -> Result<(String, String)> {
    ensure!(
        intake.version != plan_version,
        "Intake and plan-and-review must be different workflow versions"
    );
    let id = api.create(&intent(intake, environment, ticket)).with_context(|| {
        format!("Check the Fabro run list for the ticket intake for {ticket} before retrying an uncertain submission")
    })?;
    let url = api.origin.join(&format!("runs/{id}"))?;
    eprintln!("Ticket intake: {url}");
    let snapshot = (|| -> Result<String> {
        api.start(&id)?;
        let deadline = Instant::now() + INTAKE_TIMEOUT;
        loop {
            let run: Run = get(api, &["runs", &id])?.json()?;
            match run.lifecycle.status.kind.as_str() {
                "succeeded" => break,
                "submitted" | "pending" | "runnable" | "queued" | "starting" | "running" => (),
                state => bail!("Ticket intake did not complete successfully ({state})"),
            }
            ensure!(
                Instant::now() < deadline,
                "Timed out waiting for ticket intake"
            );
            thread::sleep(Duration::from_secs(2));
        }
        download(api, &id, ticket)
    })()
    .with_context(|| format!("Planning was not started. Check {url} before retrying"))?;
    Ok((id, snapshot))
}

fn endpoint(api: &Api, parts: &[&str]) -> Result<Url> {
    let mut url = api.origin.clone();
    url.path_segments_mut()
        .map_err(|()| anyhow::anyhow!("Invalid Fabro origin"))?
        .pop_if_empty()
        .extend(["api", "v1"])
        .extend(parts);
    Ok(url)
}

fn get(api: &Api, parts: &[&str]) -> Result<reqwest::blocking::Response> {
    Ok(api
        .http
        .get(endpoint(api, parts)?)
        .bearer_auth(&api.token)
        .send()?
        .error_for_status()?)
}

fn find_snapshot(stages: &[Stage], artifacts: Vec<Artifact>) -> Result<Artifact> {
    ensure!(
        stages
            .iter()
            .any(|s| s.node_id == "verify" && s.status == "succeeded"),
        "Ticket intake did not validate the snapshot"
    );
    let mut candidates = artifacts.into_iter().filter(|a| {
        a.relative_path == SNAPSHOT_PATH
            && stages
                .iter()
                .any(|s| s.id == a.stage_id && s.node_id == "lookup" && s.status == "succeeded")
    });
    let snapshot = candidates
        .next()
        .context("No validated ticket snapshot was captured")?;
    ensure!(
        candidates.next().is_none(),
        "Ticket intake produced ambiguous snapshots"
    );
    Ok(snapshot)
}

fn download(api: &Api, id: &str, ticket: &str) -> Result<String> {
    let List { data: stages } = get(api, &["runs", id, "stages"])?.json()?;
    let List { data: artifacts } = get(api, &["runs", id, "artifacts"])?.json()?;
    let artifact = find_snapshot(&stages, artifacts)?;
    let mut url = endpoint(
        api,
        &[
            "runs",
            id,
            "stages",
            &artifact.stage_id,
            "artifacts",
            "download",
        ],
    )?;
    url.query_pairs_mut()
        .append_pair("filename", SNAPSHOT_PATH)
        .append_pair("retry", &artifact.retry.to_string());
    let mut bytes = Vec::new();
    api.http
        .get(url)
        .bearer_auth(&api.token)
        .send()?
        .error_for_status()?
        .take(MAX_PAYLOAD as u64 + 1)
        .read_to_end(&mut bytes)?;
    payload(&bytes, ticket)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_must_come_from_a_successful_lookup_and_verification() {
        let rows = || {
            vec![Artifact {
                stage_id: "lookup@1".into(),
                relative_path: SNAPSHOT_PATH.into(),
                retry: 1,
            }]
        };
        let mut stages = vec![Stage {
            id: "lookup@1".into(),
            node_id: "lookup".into(),
            status: "succeeded".into(),
        }];
        assert!(find_snapshot(&stages, rows()).is_err());
        stages.push(Stage {
            id: "verify@1".into(),
            node_id: "verify".into(),
            status: "succeeded".into(),
        });
        assert!(find_snapshot(&stages, rows()).is_ok());
        assert!(find_snapshot(&stages, rows().into_iter().chain(rows()).collect()).is_err());
    }

    #[test]
    fn handoff_preserves_exact_bytes_and_rejects_mismatches() -> Result<()> {
        let snapshot = br#"{"schema_version":1,"ticket_id":"TK-42","title":"A ticket","description":"A brief"}"#;
        assert_eq!(STANDARD.decode(payload(snapshot, "TK-42")?)?, snapshot);
        assert!(payload(snapshot, "TK-43").is_err());
        assert!(payload(&vec![0; MAX_PAYLOAD + 1], "TK-42").is_err());
        Ok(())
    }
}
