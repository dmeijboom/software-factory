use std::{path::PathBuf, time::Duration};

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("Plan not found")]
    NotFound,
    #[error("{0}")]
    Database(#[from] rusqlite::Error),
    #[error("{0}")]
    Task(#[from] tokio::task::JoinError),
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Workspace {
    /// Stable repo identity, normally the origin URL (without credentials).
    pub repo: String,
    /// Canonical absolute path of the JJ workspace root.
    pub root: String,
    /// Full JJ change ID, not the commit ID or a shortened prefix.
    pub change_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Submission {
    /// Stable Kaneo ticket ID.
    pub ticket_id: String,
    pub workspace: Workspace,
    /// The complete plan to review, including acceptance criteria and checks.
    pub plan: String,
    /// Latest version ID for a revision; omit for the first submission.
    pub expected_version: Option<i64>,
    /// Unique per submission. Reuse this key and the same payload on retry.
    pub idempotency_key: String,
}

#[derive(Debug, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Decision {
    Pending,
    Approved,
    ChangesRequested { feedback: String },
}

impl Decision {
    pub fn request_changes(feedback: &str) -> Result<Self> {
        let feedback = feedback.trim();
        if feedback.is_empty() || feedback.len() > 16_384 {
            return Err(Error::Invalid(
                "Feedback must be between 1 and 16,384 bytes.",
            ));
        }
        Ok(Self::ChangesRequested {
            feedback: feedback.to_owned(),
        })
    }
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct Version {
    pub version: i64,
    pub number: i64,
    pub current_version: i64,
    pub ticket_id: String,
    pub workspace: Workspace,
    pub plan: String,
    pub decision: Decision,
    pub submitted_at: String,
    pub decided_at: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Store(PathBuf);

impl Store {
    pub fn open(path: PathBuf) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let store = Self(path);
        store.connect()?.execute_batch(include_str!("schema.sql"))?;
        Ok(store)
    }

    fn connect(&self) -> Result<Connection> {
        let conn = Connection::open(&self.0)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        Ok(conn)
    }

    pub async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || operation(&mut store.connect()?)).await?
    }
}

pub fn submit(conn: &mut Connection, input: Submission) -> Result<Version> {
    for value in [
        &input.ticket_id,
        &input.workspace.repo,
        &input.workspace.root,
        &input.workspace.change_id,
        &input.idempotency_key,
    ] {
        if value.trim().is_empty() || value.len() > 4096 {
            return Err(Error::Invalid(
                "Ticket, workspace, and idempotency fields must be nonempty and at most 4,096 bytes.",
            ));
        }
    }
    if input.plan.trim().is_empty() || input.plan.len() > 65_536 {
        return Err(Error::Invalid("Plan must be between 1 and 65,536 bytes."));
    }
    if !std::path::Path::new(&input.workspace.root).is_absolute() {
        return Err(Error::Invalid("Workspace root must be an absolute path."));
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = match latest(&tx, &input.ticket_id) {
        Ok(version) => Some(version),
        Err(Error::NotFound) => None,
        Err(error) => return Err(error),
    };
    if let Some(current) = &current {
        if current.workspace != input.workspace {
            return Err(Error::Conflict(
                "Ticket is bound to another repo or JJ workspace.",
            ));
        }
        let existing = tx.query_row(
            "SELECT id, previous_version FROM versions WHERE ticket_id = ?1 AND idempotency_key = ?2",
            params![input.ticket_id, input.idempotency_key],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
        ).optional()?;
        if let Some((id, previous)) = existing {
            let version = get(&tx, id)?;
            return if version.plan == input.plan && previous == input.expected_version {
                Ok(version)
            } else {
                Err(Error::Conflict(
                    "Idempotency key already used with a different submission.",
                ))
            };
        }
    }
    if current.as_ref().map(|plan| plan.version) != input.expected_version {
        return Err(Error::Conflict(
            "Plan version changed. Fetch the latest plan before submitting.",
        ));
    }
    if current.is_none() {
        tx.execute(
            "INSERT INTO tickets (id, repo, root, change_id) VALUES (?1, ?2, ?3, ?4)",
            params![
                input.ticket_id,
                input.workspace.repo,
                input.workspace.root,
                input.workspace.change_id
            ],
        )?;
    }
    let number = current.map_or(1, |plan| plan.number + 1);
    let id = tx.query_row(
        "INSERT INTO versions (ticket_id, number, plan, idempotency_key, previous_version)
         VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
        params![
            input.ticket_id,
            number,
            input.plan,
            input.idempotency_key,
            input.expected_version
        ],
        |row| row.get(0),
    )?;
    let version = get(&tx, id)?;
    tx.commit()?;
    Ok(version)
}

pub fn decide(conn: &mut Connection, id: i64, decision: Decision) -> Result<()> {
    let (state, feedback) = match decision {
        Decision::Approved => ("approved", None),
        Decision::ChangesRequested { feedback } => ("changes_requested", Some(feedback)),
        Decision::Pending => return Err(Error::Invalid("Pending is not a review decision.")),
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = get(&tx, id)?;
    if version.current_version != id || version.decision != Decision::Pending {
        return Err(Error::Conflict(
            "This version is no longer current and pending.",
        ));
    }
    tx.execute(
        "UPDATE versions SET state = ?1, feedback = ?2, decided_at = CURRENT_TIMESTAMP WHERE id = ?3",
        params![state, feedback, id],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn get(conn: &Connection, id: i64) -> Result<Version> {
    conn.query_row(&format!("{SELECT} WHERE v.id = ?1"), [id], version_from_row)
        .optional()?
        .ok_or(Error::NotFound)
}

pub fn latest(conn: &Connection, ticket: &str) -> Result<Version> {
    conn.query_row(
        &format!("{SELECT} WHERE v.ticket_id = ?1 ORDER BY v.number DESC LIMIT 1"),
        [ticket],
        version_from_row,
    )
    .optional()?
    .ok_or(Error::NotFound)
}

const SELECT: &str = "SELECT v.id, v.number,
    (SELECT id FROM versions WHERE ticket_id = t.id ORDER BY number DESC LIMIT 1),
    t.id, t.repo, t.root, t.change_id, v.plan, v.state, v.feedback, v.submitted_at, v.decided_at
    FROM versions v JOIN tickets t ON v.ticket_id = t.id";

fn version_from_row(row: &Row<'_>) -> rusqlite::Result<Version> {
    let state: String = row.get(8)?;
    let decision = match state.as_str() {
        "pending" => Decision::Pending,
        "approved" => Decision::Approved,
        "changes_requested" => Decision::ChangesRequested {
            feedback: row.get(9)?,
        },
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    Ok(Version {
        version: row.get(0)?,
        number: row.get(1)?,
        current_version: row.get(2)?,
        ticket_id: row.get(3)?,
        workspace: Workspace {
            repo: row.get(4)?,
            root: row.get(5)?,
            change_id: row.get(6)?,
        },
        plan: row.get(7)?,
        decision,
        submitted_at: row.get(10)?,
        decided_at: row.get(11)?,
    })
}
