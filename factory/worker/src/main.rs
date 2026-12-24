//! Evidence validation and approval boundaries for native Fabro workflows.
mod evidence;
mod revision;
use std::{fs::File, io::Read, path::Path};

use anyhow::{Result, ensure};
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
    Begin {
        pinned_sha: String,
        workspace: String,
        project: String,
    },
    Plan {
        #[arg(long)]
        pinned_sha: String,
    },
    Candidate {
        pinned_sha: String,
    },
    Collect,
    Record {
        name: String,
    },
    Revision,
    Repair {
        #[arg(long)]
        human: bool,
    },
    Approve,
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

fn main() -> Result<()> {
    match Cli::parse().command {
        Operation::VerifyTicketSnapshot { ticket_id } => {
            verify_ticket_snapshot(Path::new("review-evidence"), &ticket_id)
        }
        Operation::Begin {
            pinned_sha,
            workspace,
            project,
        } => evidence::begin(&pinned_sha, &workspace, &project),
        Operation::Plan { pinned_sha } => evidence::plan(&pinned_sha),
        Operation::Candidate { pinned_sha } => revision::candidate(&pinned_sha),
        Operation::Collect => revision::collect(),
        Operation::Record { name } => revision::record(&name),
        Operation::Revision => revision::finish(),
        Operation::Repair { human } => revision::repair(human),
        Operation::Approve => revision::approve(),
    }
}
