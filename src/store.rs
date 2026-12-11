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
    /// Canonical absolute path of the Git worktree root.
    pub root: String,
    /// Full Git HEAD hash. Required for submission; null only on older versions.
    pub commit: Option<String>,
    /// Git branch name. Null when HEAD is detached.
    pub branch: Option<String>,
}

#[derive(Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Kaneo {
    /// Human-readable ticket key, e.g. ENG-42.
    pub ticket_key: Option<String>,
    pub title: Option<String>,
    /// HTTP(S) URL to the Kaneo ticket, if known.
    pub url: Option<String>,
    /// Stable Kaneo project ID for the board.
    pub board_id: Option<String>,
    pub board_name: Option<String>,
}

#[derive(Debug, Eq, JsonSchema, PartialEq, Serialize)]
pub struct GitIdentity {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct ClientIdentity {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Agent {
    pub name: String,
    pub version: String,
    pub model: Option<String>,
    pub session_id: Option<String>,
    pub reasoning: Option<String>,
}

pub struct Attribution {
    pub requester: GitIdentity,
    pub agent_name: String,
    pub agent_version: String,
    pub mcp_client: ClientIdentity,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Submission {
    /// Stable Kaneo ticket ID.
    pub ticket_id: String,
    pub workspace: Workspace,
    #[serde(default)]
    pub kaneo: Kaneo,
    /// Actual coding harness and release version. Required when calling through an MCP bridge.
    pub harness: Option<ClientIdentity>,
    /// Model ID used to generate this plan, preferably as provider/model.
    pub agent_model: String,
    /// Harness session or run ID, never a path or transcript.
    pub agent_session_id: Option<String>,
    /// Effective reasoning level for this run, if the harness reports it.
    pub agent_reasoning: Option<String>,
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
    ChangesRequested {
        feedback: String,
    },
    Cancelled {
        by: String,
        at: String,
        reason: Option<String>,
    },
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
    pub kaneo: Kaneo,
    pub submitted_by: Option<String>,
    pub requester: Option<GitIdentity>,
    pub agent: Option<Agent>,
    pub mcp_client: Option<ClientIdentity>,
    pub reviewed_by: Option<String>,
    pub plan: String,
    pub decision: Decision,
    pub previous_decision: Option<Decision>,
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
        let mut conn = store.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version = tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
        let migrations = [
            include_str!("metadata.sql"),
            include_str!("git.sql"),
            include_str!("trace.sql"),
            include_str!("run.sql"),
            include_str!("mcp_client.sql"),
            include_str!("revisions.sql"),
        ];
        if !(0..=migrations.len() as i64).contains(&version) {
            anyhow::bail!("Unsupported plan database version {version}");
        }
        if version == 0 {
            tx.execute_batch(include_str!("schema.sql"))?;
        }
        for migration in migrations.iter().skip(version as usize) {
            tx.execute_batch(migration)?;
        }
        tx.commit()?;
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

    pub async fn wait_for_review(
        &self,
        ticket_id: String,
        version: i64,
        wait: Duration,
    ) -> Result<bool> {
        let deadline = tokio::time::Instant::now() + wait;
        let ticket_id = std::sync::Arc::<str>::from(ticket_id);
        loop {
            let id = ticket_id.clone();
            let decided = self
                .run(move |conn| {
                    let current = latest(conn, &id)?;
                    if current.version != version {
                        return Err(Error::Conflict(
                            "Plan version changed while waiting for review.",
                        ));
                    }
                    Ok(current.decision != Decision::Pending)
                })
                .await?;
            if decided || tokio::time::Instant::now() >= deadline {
                return Ok(decided);
            }
            tokio::time::sleep_until(
                deadline.min(tokio::time::Instant::now() + Duration::from_secs(1)),
            )
            .await;
        }
    }
}

pub fn submit(
    conn: &mut Connection,
    input: Submission,
    attribution: Attribution,
) -> Result<Version> {
    for value in [
        &input.ticket_id,
        &input.workspace.repo,
        &input.workspace.root,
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
        return Err(Error::Invalid(
            "Git worktree root must be an absolute path.",
        ));
    }
    let commit = input
        .workspace
        .commit
        .as_deref()
        .filter(|commit| {
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .ok_or(Error::Invalid(
            "Workspace commit must be a full Git HEAD hash.",
        ))?;

    let trace_field = |value: &str| {
        !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
    };
    if !trace_field(&input.agent_model) {
        return Err(Error::Invalid(
            "Record the model used to generate the plan.",
        ));
    }
    if [&input.agent_session_id, &input.agent_reasoning]
        .into_iter()
        .flatten()
        .any(|value| !trace_field(value))
    {
        return Err(Error::Invalid(
            "Session ID and reasoning must be nonempty and at most 256 bytes.",
        ));
    }
    if input
        .agent_session_id
        .as_deref()
        .is_some_and(|id| id.contains(['/', '\\']))
    {
        return Err(Error::Invalid("Provide a harness session ID, not a path."));
    }
    if !trace_field(&attribution.agent_name)
        || !trace_field(&attribution.agent_version)
        || !trace_field(&attribution.mcp_client.name)
        || !trace_field(&attribution.mcp_client.version)
    {
        return Err(Error::Invalid(
            "Record the harness and MCP client names and versions.",
        ));
    }
    for value in [
        &input.kaneo.ticket_key,
        &input.kaneo.title,
        &input.kaneo.url,
        &input.kaneo.board_id,
        &input.kaneo.board_name,
        &input.workspace.branch,
    ]
    .into_iter()
    .flatten()
    {
        if value.trim().is_empty() || value.len() > 4096 {
            return Err(Error::Invalid(
                "Metadata must be nonempty and at most 4,096 bytes.",
            ));
        }
    }
    if input.kaneo.url.as_deref().is_some_and(|url| !http_url(url)) {
        return Err(Error::Invalid("Kaneo URL must be an absolute HTTP(S) URL."));
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = match latest(&tx, &input.ticket_id) {
        Ok(version) => Some(version),
        Err(Error::NotFound) => None,
        Err(error) => return Err(error),
    };
    if let Some(current) = &current {
        if current.workspace.repo != input.workspace.repo
            || current.workspace.root != input.workspace.root
        {
            return Err(Error::Conflict(
                "Ticket is bound to another repository or Git worktree.",
            ));
        }
        let existing = tx.query_row(
            "SELECT id, previous_version FROM versions WHERE ticket_id = ?1 AND idempotency_key = ?2",
            params![input.ticket_id, input.idempotency_key],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
        ).optional()?;
        if let Some((id, previous)) = existing {
            let version = get(&tx, id)?;
            return if version.plan == input.plan
                && previous == input.expected_version
                && version.workspace == input.workspace
                && version.kaneo == input.kaneo
                && version.agent.as_ref().is_some_and(|agent| {
                    agent.model.as_ref() == Some(&input.agent_model)
                        && agent.session_id == input.agent_session_id
                        && agent.reasoning == input.agent_reasoning
                }) {
                Ok(version)
            } else {
                Err(Error::Conflict(
                    "Idempotency key already used with a different submission.",
                ))
            };
        }
    }
    if current
        .as_ref()
        .is_some_and(|plan| matches!(plan.decision, Decision::Cancelled { .. }))
    {
        return Err(Error::Conflict(
            "This plan was cancelled and cannot be revised.",
        ));
    }
    if current.as_ref().map(|plan| plan.version) != input.expected_version {
        return Err(Error::Conflict(
            "Plan version changed. Fetch the latest plan before submitting.",
        ));
    }
    if current.is_none() {
        tx.execute(
            "INSERT INTO tickets (id, repo, root) VALUES (?1, ?2, ?3)",
            params![input.ticket_id, input.workspace.repo, input.workspace.root],
        )?;
    }
    let number = current.map_or(1, |plan| plan.number + 1);
    let id = tx.query_row(
        "INSERT INTO versions (ticket_id, number, plan, idempotency_key, previous_version,
           ticket_key, ticket_title, ticket_url, board_id, board_name, git_commit, git_branch,
           requester_name, requester_email, agent_name, agent_version, agent_model, agent_session_id, agent_reasoning,
           mcp_client_name, mcp_client_version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21) RETURNING id",
        params![
            input.ticket_id,
            number,
            input.plan,
            input.idempotency_key,
            input.expected_version,
            input.kaneo.ticket_key,
            input.kaneo.title,
            input.kaneo.url,
            input.kaneo.board_id,
            input.kaneo.board_name,
            commit,
            input.workspace.branch,
            attribution.requester.name,
            attribution.requester.email,
            attribution.agent_name,
            attribution.agent_version,
            input.agent_model,
            input.agent_session_id,
            input.agent_reasoning,
            attribution.mcp_client.name,
            attribution.mcp_client.version,
        ],
        |row| row.get(0),
    )?;
    let version = get(&tx, id)?;
    tx.commit()?;
    Ok(version)
}

pub fn decide(conn: &mut Connection, id: i64, decision: Decision, reviewer: &str) -> Result<()> {
    let reviewer = validate_actor(reviewer)?;
    let (state, feedback) = match decision {
        Decision::Approved => ("approved", None),
        Decision::ChangesRequested { feedback } => ("changes_requested", Some(feedback)),
        Decision::Pending | Decision::Cancelled { .. } => {
            return Err(Error::Invalid("Expected approval or requested changes."));
        }
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = get(&tx, id)?;
    if version.current_version != id || version.decision != Decision::Pending {
        return Err(Error::Conflict(
            "This version is no longer current and pending.",
        ));
    }
    if state == "approved" && version.workspace.commit.is_none() {
        return Err(Error::Conflict(
            "Submit a Git-based revision before approving this plan.",
        ));
    }
    tx.execute(
        "UPDATE versions SET state = ?1, feedback = ?2, reviewed_by = ?3,
          decided_at = CURRENT_TIMESTAMP WHERE id = ?4",
        params![state, feedback, reviewer, id],
    )?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn validate_actor(reviewer: &str) -> Result<&str> {
    let reviewer = reviewer.trim();
    if reviewer.is_empty()
        || reviewer.chars().count() > 120
        || reviewer.chars().any(char::is_control)
    {
        return Err(Error::Invalid("Enter your Git name (1–120 characters)."));
    }
    Ok(reviewer)
}

pub fn cancel(conn: &mut Connection, id: i64, actor: &str, reason: &str) -> Result<()> {
    let actor = validate_actor(actor)?;
    let reason = reason.trim();
    if reason.len() > 4096 {
        return Err(Error::Invalid(
            "Cancellation reason must be at most 4,096 bytes.",
        ));
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = get(&tx, id)?;
    if version.current_version != id || matches!(version.decision, Decision::Cancelled { .. }) {
        return Err(Error::Conflict(
            "Only the current, uncancelled plan can be cancelled.",
        ));
    }
    tx.execute(
        "UPDATE versions SET cancelled_at = CURRENT_TIMESTAMP, cancelled_by = ?1,
          cancellation_reason = NULLIF(?2, '') WHERE id = ?3",
        params![actor, reason, id],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn get(conn: &Connection, id: i64) -> Result<Version> {
    conn.query_row(&format!("{SELECT} WHERE v.id = ?1"), [id], version_from_row)
        .optional()?
        .ok_or(Error::NotFound)
}

pub struct VersionEntry {
    pub id: i64,
    pub number: i64,
    pub state: String,
}

pub fn history(conn: &Connection, ticket: &str) -> Result<Vec<VersionEntry>> {
    let mut statement = conn.prepare(
        "SELECT id, number, CASE WHEN cancelled_at IS NOT NULL THEN 'cancelled' ELSE state END
         FROM versions WHERE ticket_id = ?1 ORDER BY number DESC",
    )?;
    let rows = statement.query_map([ticket], |row| {
        Ok(VersionEntry {
            id: row.get(0)?,
            number: row.get(1)?,
            state: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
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
    t.id, t.repo, t.root, v.git_commit, v.plan, v.state, v.feedback, v.submitted_at, v.decided_at,
    v.ticket_key, v.ticket_title, v.ticket_url, v.board_id, v.board_name, v.submitted_by, v.reviewed_by, v.git_branch,
    v.requester_name, v.requester_email, v.agent_name, v.agent_version, v.agent_model,
    v.cancelled_at, v.cancelled_by, v.cancellation_reason, v.agent_session_id, v.agent_reasoning, v.mcp_client_name, v.mcp_client_version
    FROM versions v JOIN tickets t ON v.ticket_id = t.id";

fn version_from_row(row: &Row<'_>) -> rusqlite::Result<Version> {
    let state: String = row.get(8)?;
    let review = match state.as_str() {
        "pending" => Decision::Pending,
        "approved" => Decision::Approved,
        "changes_requested" => Decision::ChangesRequested {
            feedback: row.get(9)?,
        },
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    let (decision, previous_decision) = match row.get::<_, Option<String>>(25)? {
        Some(at) => (
            Decision::Cancelled {
                at,
                by: row.get(26)?,
                reason: row.get(27)?,
            },
            Some(review),
        ),
        None => (review, None),
    };
    Ok(Version {
        version: row.get(0)?,
        number: row.get(1)?,
        current_version: row.get(2)?,
        ticket_id: row.get(3)?,
        workspace: Workspace {
            repo: row.get(4)?,
            root: row.get(5)?,
            commit: row.get(6)?,
            branch: row.get(19)?,
        },
        kaneo: Kaneo {
            ticket_key: row.get(12)?,
            title: row.get(13)?,
            url: row.get(14)?,
            board_id: row.get(15)?,
            board_name: row.get(16)?,
        },
        submitted_by: row.get(17)?,
        requester: match row.get::<_, Option<String>>(20)? {
            Some(name) => Some(GitIdentity {
                name,
                email: row.get(21)?,
            }),
            None => None,
        },
        agent: match row.get::<_, Option<String>>(22)? {
            Some(name) => Some(Agent {
                name,
                version: row.get(23)?,
                model: row.get(24)?,
                session_id: row.get(28)?,
                reasoning: row.get(29)?,
            }),
            None => None,
        },
        mcp_client: match row.get::<_, Option<String>>(30)? {
            Some(name) => Some(ClientIdentity {
                name,
                version: row.get(31)?,
            }),
            None => None,
        },
        reviewed_by: row.get(18)?,
        plan: row.get(7)?,
        decision,
        previous_decision,
        submitted_at: row.get(10)?,
        decided_at: row.get(11)?,
    })
}

pub fn http_url(url: &str) -> bool {
    url.parse::<axum::http::Uri>().is_ok_and(|uri| {
        matches!(uri.scheme_str(), Some("http" | "https"))
            && uri
                .authority()
                .is_some_and(|authority| !authority.as_str().contains('@'))
    })
}

pub const REVIEW_STATES: [(&str, &str, &str); 4] = [
    ("pending", "Pending review", "secondary"),
    ("approved", "Approved", "primary"),
    ("changes_requested", "Changes requested", "outline"),
    ("cancelled", "Cancelled", "destructive"),
];

pub struct PlanSummary {
    pub version: i64,
    pub number: i64,
    pub ticket_id: String,
    pub ticket_key: Option<String>,
    pub title: Option<String>,
    pub repo: String,
    pub board_id: Option<String>,
    pub board_name: Option<String>,
    pub state: String,
    pub requester: Option<String>,
    pub submitted_by: Option<String>,
    pub agent: Option<String>,
    pub reviewed_by: Option<String>,
}

pub fn directory(conn: &Connection) -> Result<Vec<PlanSummary>> {
    let mut statement = conn.prepare(
        "SELECT v.id, v.number, t.id, v.ticket_key, v.ticket_title, t.repo,
           v.board_id, v.board_name, CASE WHEN v.cancelled_at IS NOT NULL THEN 'cancelled' ELSE v.state END,
           v.requester_name, v.submitted_by, v.agent_name, v.reviewed_by
         FROM tickets t JOIN versions v ON v.id = (
           SELECT id FROM versions WHERE ticket_id = t.id ORDER BY number DESC LIMIT 1
         ) ORDER BY v.id DESC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(PlanSummary {
            version: row.get(0)?,
            number: row.get(1)?,
            ticket_id: row.get(2)?,
            ticket_key: row.get(3)?,
            title: row.get(4)?,
            repo: row.get(5)?,
            board_id: row.get(6)?,
            board_name: row.get(7)?,
            state: row.get(8)?,
            requester: row.get(9)?,
            submitted_by: row.get(10)?,
            agent: row.get(11)?,
            reviewed_by: row.get(12)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
