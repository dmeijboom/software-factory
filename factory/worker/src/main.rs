//! Evidence validation and approval boundaries for native Fabro workflows.
mod evidence;
mod revision;
use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};

const MAX_TICKET: usize = 64 * 1024;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {
    PinTicket {
        ticket_id: String,
    },
    Begin {
        pinned_sha: String,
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

#[derive(Deserialize, Serialize)]
struct Ticket {
    schema_version: u32,
    ticket_id: String,
    title: String,
    description: String,
}

fn pin_ticket(expected: &str) -> Result<()> {
    let ticket: Ticket = evidence::stdin()?;
    ensure!(
        ticket.ticket_id == expected,
        "Ticket snapshot must match the requested ticket ID exactly"
    );
    ensure!(
        ticket.title.len() + ticket.description.len() <= MAX_TICKET,
        "Ticket snapshot exceeds 64 KiB combined"
    );
    evidence::write("ticket.json", &ticket)
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Operation::PinTicket { ticket_id } => pin_ticket(&ticket_id),
        Operation::Begin { pinned_sha } => evidence::begin(&pinned_sha),
        Operation::Plan { pinned_sha } => evidence::plan(&pinned_sha),
        Operation::Candidate { pinned_sha } => revision::candidate(&pinned_sha),
        Operation::Collect => revision::collect(),
        Operation::Record { name } => revision::record(&name),
        Operation::Revision => revision::finish(),
        Operation::Repair { human } => revision::repair(human),
        Operation::Approve => revision::approve(),
    }
}
