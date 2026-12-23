use rusqlite::{Connection, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    checks,
    store::{self, Error},
    workflow::Stage,
};

#[derive(Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct FollowUp {
    /// Stable Kaneo ID of the separately created ticket.
    pub follow_up_ticket_id: String,
    /// Workflow stage in which the work was deferred.
    pub stage: Stage,
    /// Human-readable Kaneo ticket key, if known.
    pub ticket_key: Option<String>,
    /// HTTP(S) URL of the follow-up ticket, if known.
    pub url: Option<String>,
    /// What is deferred and why it will not be fixed in this stage (up to 4096 bytes).
    pub reason: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct Record {
    /// Stable Kaneo ID of the existing Factory work item.
    pub ticket_id: String,
    pub follow_up: FollowUp,
}

pub fn record(conn: &mut Connection, input: Record) -> Result<FollowUp, Error> {
    let Record {
        ticket_id,
        mut follow_up,
    } = input;
    for id in [&ticket_id, &follow_up.follow_up_ticket_id] {
        if id.trim().is_empty()
            || id.trim() != id
            || id.len() > 4096
            || id.chars().any(char::is_control)
        {
            return Err(Error::Invalid("Supply stable Kaneo ticket IDs."));
        }
    }
    if ticket_id == follow_up.follow_up_ticket_id {
        return Err(Error::Invalid("A ticket cannot be its own follow-up."));
    }
    follow_up.reason = follow_up.reason.trim().to_owned();
    if follow_up.reason.is_empty() || follow_up.reason.len() > 4096 {
        return Err(Error::Invalid(
            "Supply a deferral reason of up to 4096 bytes.",
        ));
    }
    if follow_up.ticket_key.as_ref().is_some_and(|key| {
        key.trim().is_empty() || key.len() > 120 || key.chars().any(char::is_control)
    }) {
        return Err(Error::Invalid(
            "Supply a single-line ticket key of up to 120 bytes.",
        ));
    }
    if follow_up
        .url
        .as_ref()
        .is_some_and(|url| url.len() > 4096 || !store::http_url(url))
    {
        return Err(Error::Invalid(
            "Supply a valid HTTP(S) ticket URL without credentials.",
        ));
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_ticket(&tx, &ticket_id)?;
    let inserted = tx.execute(
        "INSERT INTO follow_ups (ticket_id, follow_up_ticket_id, stage, ticket_key, url, reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(ticket_id, follow_up_ticket_id) DO NOTHING",
        params![
            ticket_id,
            follow_up.follow_up_ticket_id,
            checks::encode(&follow_up.stage)?,
            follow_up.ticket_key,
            follow_up.url,
            follow_up.reason
        ],
    )?;
    if inserted == 0 {
        let existing = tx.query_row(
            "SELECT follow_up_ticket_id, stage, ticket_key, url, reason FROM follow_ups
             WHERE ticket_id = ?1 AND follow_up_ticket_id = ?2",
            params![ticket_id, follow_up.follow_up_ticket_id],
            from_row,
        )?;
        if existing != follow_up {
            return Err(Error::Conflict(
                "This follow-up ticket is already linked with different details.",
            ));
        }
    }
    tx.commit()?;
    Ok(follow_up)
}

pub fn require_ticket(conn: &Connection, ticket_id: &str) -> Result<(), Error> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM tickets WHERE id = ?1)",
        [ticket_id],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(Error::Invalid(
            "No Factory work item found for this ticket. Start the workflow first.",
        ));
    }
    Ok(())
}

pub fn list(conn: &Connection, ticket_id: &str) -> rusqlite::Result<Vec<FollowUp>> {
    conn.prepare("SELECT follow_up_ticket_id, stage, ticket_key, url, reason FROM follow_ups WHERE ticket_id = ?1 ORDER BY rowid")?
        .query_map([ticket_id], from_row)?
        .collect()
}

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FollowUp> {
    Ok(FollowUp {
        follow_up_ticket_id: row.get(0)?,
        stage: checks::decode(row, 1)?,
        ticket_key: row.get(2)?,
        url: row.get(3)?,
        reason: row.get(4)?,
    })
}
