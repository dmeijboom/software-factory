//! Deterministic validation for the native Fabro ticket intake workflow.
use std::{fs, fs::File, io::Read, path::Path, process::Command};

use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::{Parser, Subcommand};
use serde::Deserialize;

const MAX_TICKET: usize = 64 * 1024;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {
    VerifyTicketSnapshot {
        ticket_id: String,
    },
    ImportTicketSnapshot {
        ticket_id: String,
        pinned_sha: String,
        snapshot: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    schema_version: u32,
    ticket_id: String,
    title: String,
    description: String,
}

impl Ticket {
    fn validate(&self, expected: &str) -> Result<()> {
        let valid_id = expected.len() <= 64
            && expected.rsplit_once('-').is_some_and(|(key, number)| {
                !key.is_empty()
                    && key.bytes().all(|b| {
                        b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                    })
                    && !number.is_empty()
                    && number.bytes().all(|b| b.is_ascii_digit())
            });
        ensure!(
            valid_id && self.ticket_id == expected,
            "Ticket snapshot must match the requested ticket ID exactly"
        );
        ensure!(
            self.schema_version == 1
                && !self.title.trim().is_empty()
                && !self.description.trim().is_empty()
                && self.title.len() + self.description.len() <= MAX_TICKET,
            "Ticket snapshot must contain a title and description (up to 64 KiB combined)"
        );
        Ok(())
    }
}

fn verify_ticket_snapshot(evidence: &Path, expected: &str) -> Result<()> {
    ensure!(
        evidence.symlink_metadata()?.is_dir(),
        "review-evidence is not a real directory"
    );
    let path = evidence.join("ticket.json");
    ensure!(
        path.symlink_metadata()?.is_file(),
        "Expected a regular ticket snapshot"
    );
    let max = MAX_TICKET * 6 + 4096;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= max,
        "Ticket snapshot exceeds the encoded size limit"
    );
    serde_json::from_slice::<Ticket>(&bytes)?.validate(expected)
}

fn import_ticket_snapshot(evidence: &Path, expected: &str, sha: &str, payload: &str) -> Result<()> {
    ensure!(
        sha.len() == 40
            && sha
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')),
        "Expected a pinned GitHub commit SHA"
    );
    let head = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?;
    ensure!(
        head.status.success() && String::from_utf8_lossy(&head.stdout).trim() == sha,
        "Checkout HEAD does not match the pinned commit"
    );
    ensure!(
        payload.len() <= 96 * 1024,
        "Ticket snapshot exceeds the encoded handoff limit"
    );
    let bytes = STANDARD.decode(payload)?;
    serde_json::from_slice::<Ticket>(&bytes)?.validate(expected)?;
    fs::create_dir(evidence)?;
    fs::write(evidence.join("ticket.json"), bytes)?;
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Operation::VerifyTicketSnapshot { ticket_id } => {
            verify_ticket_snapshot(Path::new("review-evidence"), &ticket_id)
        }
        Operation::ImportTicketSnapshot {
            ticket_id,
            pinned_sha,
            snapshot,
        } => import_ticket_snapshot(
            Path::new("review-evidence"),
            &ticket_id,
            &pinned_sha,
            &snapshot,
        ),
    }
}
