use std::{path::PathBuf, time::Duration};

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::attachments;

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

#[derive(Debug, Default, PartialEq, Eq, JsonSchema, Serialize)]
pub struct RunProvenance {
    pub requester: Option<GitIdentity>,
    pub agent: Option<Agent>,
    pub mcp_client: Option<ClientIdentity>,
}

pub enum RunOwner {
    Plan(i64),
    Revision(i64),
}

impl RunOwner {
    pub fn ids(self) -> (Option<i64>, Option<i64>) {
        match self {
            Self::Plan(id) => (Some(id), None),
            Self::Revision(id) => (None, Some(id)),
        }
    }
}

impl RunProvenance {
    pub fn new(
        requester: GitIdentity,
        harness: ClientIdentity,
        peer: ClientIdentity,
        model: String,
        session_id: Option<String>,
        reasoning: Option<String>,
    ) -> Result<Self> {
        let trace_field = |value: &str| {
            !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        };
        if !trace_field(&model) {
            return Err(Error::Invalid("Record the model used for the submission."));
        }
        if [&session_id, &reasoning]
            .into_iter()
            .flatten()
            .any(|value| !trace_field(value))
        {
            return Err(Error::Invalid(
                "Session ID and reasoning must be nonempty and at most 256 bytes.",
            ));
        }
        if session_id
            .as_deref()
            .is_some_and(|id| id.contains(['/', '\\']))
        {
            return Err(Error::Invalid("Provide a harness session ID, not a path."));
        }
        if [&harness.name, &harness.version, &peer.name, &peer.version]
            .into_iter()
            .any(|value| !trace_field(value))
        {
            return Err(Error::Invalid(
                "Record the harness and MCP client names and versions.",
            ));
        }
        Ok(Self {
            requester: Some(requester),
            agent: Some(Agent {
                name: harness.name,
                version: harness.version,
                model: Some(model),
                session_id,
                reasoning,
            }),
            mcp_client: Some(peer),
        })
    }

    fn from_row(row: &Row<'_>, i: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            requester: match row.get::<_, Option<String>>(i)? {
                Some(name) => Some(GitIdentity {
                    name,
                    email: row.get(i + 1)?,
                }),
                None => None,
            },
            agent: match row.get::<_, Option<String>>(i + 2)? {
                Some(name) => Some(Agent {
                    name,
                    version: row.get(i + 3)?,
                    model: row.get(i + 4)?,
                    session_id: row.get(i + 5)?,
                    reasoning: row.get(i + 6)?,
                }),
                None => None,
            },
            mcp_client: match row.get::<_, Option<String>>(i + 7)? {
                Some(name) => Some(ClientIdentity {
                    name,
                    version: row.get(i + 8)?,
                }),
                None => None,
            },
        })
    }

    pub fn save(&self, conn: &Connection, owner: RunOwner) -> Result<()> {
        let (plan, revision) = owner.ids();
        let (Some(requester), Some(agent), Some(peer)) =
            (&self.requester, &self.agent, &self.mcp_client)
        else {
            return Err(Error::Invalid("Missing run provenance."));
        };
        conn.execute(
            "INSERT INTO run_provenance (plan_version_id, revision_id, requester_name, requester_email,
              agent_name, agent_version, agent_model, agent_session_id, agent_reasoning, mcp_client_name, mcp_client_version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![plan, revision, requester.name, requester.email, agent.name, agent.version,
                agent.model, agent.session_id, agent.reasoning, peer.name, peer.version],
        )?;
        Ok(())
    }

    pub fn for_revision(conn: &Connection, id: i64) -> Result<Self> {
        Ok(conn
            .query_row(
                "SELECT requester_name, requester_email, agent_name, agent_version, agent_model,
                    agent_session_id, agent_reasoning, mcp_client_name, mcp_client_version
             FROM run_provenance WHERE revision_id = ?1",
                [id],
                |row| Self::from_row(row, 0),
            )
            .optional()?
            .unwrap_or_default())
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Submission {
    /// True for a resubmission driven by automated findings.
    #[serde(default)]
    pub automatic_rework: bool,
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
    /// Complete, reviewer-facing Markdown. Lead with a short summary and explicit design
    /// choices (recommendation, rationale, alternatives, and consequences). Separate context,
    /// approach, and acceptance/verification. Use fenced `mermaid` diagrams for nontrivial
    /// flows and boundaries. On revisions, integrate feedback and call out changed choices.
    pub plan: String,
    /// Up to 10 attachments, at most 25 MiB in total file bytes. Omit to keep the previous version’s attachments; pass [] to remove all.
    pub attachments: Option<Vec<attachments::Input>>,
    /// Latest version ID for a revision; omit for the first submission.
    pub expected_version: Option<i64>,
    /// Unique per submission. Reuse this key and the same payload on retry.
    pub idempotency_key: String,
}

#[derive(Debug, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Decision {
    Pending,
    Approved {
        #[serde(skip_serializing_if = "Option::is_none")]
        feedback: Option<String>,
    },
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
    pub fn approve(feedback: &str) -> Result<Self> {
        let feedback = feedback.trim();
        validate_feedback(feedback, true)?;
        Ok(Self::Approved {
            feedback: (!feedback.is_empty()).then(|| feedback.to_owned()),
        })
    }

    pub(crate) fn feedback(&self) -> Option<&str> {
        match self {
            Self::Approved { feedback } => feedback.as_deref(),
            Self::ChangesRequested { feedback } => Some(feedback),
            _ => None,
        }
    }

    pub fn request_changes(feedback: &str) -> Result<Self> {
        let feedback = feedback.trim();
        validate_feedback(feedback, false)?;
        Ok(Self::ChangesRequested {
            feedback: feedback.to_owned(),
        })
    }
}

pub(crate) fn validate_feedback(feedback: &str, allow_empty: bool) -> Result<()> {
    if (!allow_empty && feedback.is_empty()) || feedback.len() > 16_384 {
        return Err(Error::Invalid(if allow_empty {
            "Feedback must be at most 16,384 bytes."
        } else {
            "Feedback must be between 1 and 16,384 bytes."
        }));
    }
    Ok(())
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct Version {
    pub follow_ups: Vec<crate::follow_ups::FollowUp>,
    pub workflow: crate::workflow::Policy,
    pub automatic_revisions_used: u32,
    #[serde(skip)]
    pub automatic_rework: bool,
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
    #[serde(skip)]
    pub(crate) dismissed_groups: std::collections::BTreeSet<usize>,
    pub checks: Vec<crate::checks::Check>,
    pub plan: String,
    pub attachments: Vec<attachments::Summary>,
    pub decision: Decision,
    pub previous_decision: Option<Decision>,
    pub submitted_at: String,
    pub decided_at: Option<String>,
}

impl Version {
    pub(crate) fn can_dismiss_findings(&self) -> bool {
        self.current_version == self.version
            && self.decision == Decision::Pending
            && self.workflow.has(crate::workflow::Stage::ApprovePlan)
            && !self.checks.iter().any(|check| check.status.pending())
    }

    pub(crate) fn actionable_checks(&self) -> Vec<crate::checks::Check> {
        let mut checks = self.checks.clone();
        if !self.dismissed_groups.is_empty() {
            let removed: Vec<_> = crate::checks::finding_groups(&checks)
                .into_iter()
                .filter(|group| self.dismissed_groups.contains(&group.id))
                .flat_map(|group| group.reports.into_iter().map(|report| report.source))
                .collect();
            for check in checks
                .iter_mut()
                .filter(|check| check.kind == crate::checks::Kind::Agent)
            {
                let mut index = 0;
                check.findings.retain(|_| {
                    let keep = !removed
                        .iter()
                        .any(|source| source.check == check.name && source.index == index);
                    index += 1;
                    keep
                });
            }
        }
        checks
    }

    pub(crate) fn check_cursor(&self) -> String {
        let mut cursor = crate::checks::cursor(&self.checks);
        for id in &self.dismissed_groups {
            cursor.push_str(&format!(";{id}"));
        }
        cursor
    }
}

#[derive(Debug, JsonSchema, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReviewUpdate {
    Pending,
    WorkflowFinished {
        stage: &'static str,
    },
    Decided,
    ChecksChanged {
        check_cursor: String,
        checks: Vec<crate::checks::Check>,
    },
}

#[derive(Clone, Debug)]
pub struct Store(PathBuf);

impl Store {
    pub(crate) fn adoption_dir(&self) -> PathBuf {
        let mut path = self.0.as_os_str().to_os_string();
        path.push(".adopted");
        path.into()
    }

    pub fn open(path: PathBuf) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let store = Self(path);
        let mut conn = store.connect()?;
        // Rebuilding revisions must preserve its dependent check and provenance rows.
        conn.pragma_update(None, "foreign_keys", false)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version = tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
        let migrations = [
            include_str!("migrations/metadata.sql"),
            include_str!("migrations/git.sql"),
            include_str!("migrations/trace.sql"),
            include_str!("migrations/run.sql"),
            include_str!("migrations/mcp_client.sql"),
            include_str!("migrations/revisions.sql"),
            include_str!("migrations/provenance.sql"),
            include_str!("migrations/agent_runs.sql"),
            include_str!("migrations/plan_agent_runs.sql"),
            include_str!("migrations/checks.sql"),
            include_str!("migrations/implementation.sql"),
            include_str!("migrations/verification.sql"),
            include_str!("migrations/adoption.sql"),
            include_str!("migrations/comments.sql"),
            include_str!("migrations/revision_title.sql"),
            include_str!("migrations/plan_attachments.sql"),
            include_str!("migrations/revision_activity.sql"),
            include_str!("migrations/workflow.sql"),
            include_str!("migrations/publication.sql"),
            include_str!("migrations/adr_references.sql"),
            include_str!("migrations/command_room.sql"),
            include_str!("migrations/publication_reports.sql"),
            include_str!("migrations/follow_ups.sql"),
            include_str!("migrations/duplicate_checks.sql"),
            include_str!("migrations/finding_outcomes.sql"), // Retired; keep recorded outcomes and migration numbering.
            include_str!("migrations/revision_finding_selection.sql"),
            include_str!("migrations/review_issues.sql"),
            include_str!("migrations/review_issue_dismissals.sql"),
            include_str!("migrations/review_parity.sql"),
            include_str!("migrations/plan_finding_dismissals.sql"),
            include_str!("migrations/approval_feedback.sql"),
            include_str!("migrations/command_room_chat.sql"),
        ];
        if !(0..=migrations.len() as i64).contains(&version) {
            anyhow::bail!("Unsupported plan database version {version}");
        }
        if version == 0 {
            tx.execute_batch(include_str!("migrations/schema.sql"))?;
        }
        for migration in migrations.iter().skip(version as usize) {
            tx.execute_batch(migration)?;
        }
        if version < 28 {
            crate::review_issues::seed(&tx)?;
        }
        if version < migrations.len() as i64
            && tx
                .query_row("SELECT 1 FROM pragma_foreign_key_check LIMIT 1", [], |_| {
                    Ok(())
                })
                .optional()?
                .is_some()
        {
            anyhow::bail!("Foreign key violation after database migration");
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
        check_cursor: Option<String>,
        wait: Duration,
    ) -> Result<ReviewUpdate> {
        let deadline = tokio::time::Instant::now() + wait;
        let ticket_id = std::sync::Arc::<str>::from(ticket_id);
        let check_cursor = check_cursor.map(std::sync::Arc::<str>::from);
        loop {
            let id = ticket_id.clone();
            let observed = check_cursor.clone();
            let update = self
                .run(move |conn| {
                    let current = latest(conn, &id)?;
                    if current.version != version {
                        return Err(Error::Conflict(
                            "Plan version changed while waiting for review.",
                        ));
                    }
                    if current.decision != Decision::Pending {
                        return Ok(ReviewUpdate::Decided);
                    }
                    if let Some(observed) = observed {
                        let check_cursor = current.check_cursor();
                        if check_cursor != observed.as_ref() {
                            return Ok(ReviewUpdate::ChecksChanged {
                                check_cursor,
                                checks: current.actionable_checks(),
                            });
                        }
                    }
                    Ok(ReviewUpdate::Pending)
                })
                .await?;
            if !matches!(update, ReviewUpdate::Pending) || tokio::time::Instant::now() >= deadline {
                return Ok(update);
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
    config: Option<&crate::agent_config::Config>,
    policies: &crate::workflow::Config,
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

    let run = RunProvenance::new(
        attribution.requester,
        ClientIdentity {
            name: attribution.agent_name,
            version: attribution.agent_version,
        },
        attribution.mcp_client,
        input.agent_model,
        input.agent_session_id,
        input.agent_reasoning,
    )?;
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

    let supplied_attachments = input.attachments.map(attachments::validate).transpose()?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM changes WHERE ticket_id = ?1 AND pr_url IS NOT NULL)",
        [&input.ticket_id],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Error::Conflict("This ticket uses the adopted PR workflow."));
    }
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
                && version.agent == run.agent
                && version.automatic_rework == input.automatic_rework
                && attachments::list(&tx, RunOwner::Plan(id))?
                    == match supplied_attachments {
                        Some(attachments) => attachments,
                        None => previous
                            .map(|id| attachments::list(&tx, RunOwner::Plan(id)))
                            .transpose()?
                            .unwrap_or_default(),
                    }
            {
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
    let started = crate::workflow::load(&tx, &input.ticket_id)?;
    if let Some(run) = &started {
        let repo: String = tx.query_row(
            "SELECT repo FROM tickets WHERE id = ?1",
            [&input.ticket_id],
            |row| row.get(0),
        )?;
        if run.worktree_root != input.workspace.root || repo != input.workspace.repo {
            return Err(Error::Conflict(
                "Ticket is bound to another repository or Git worktree.",
            ));
        }
    }
    let policy = started
        .as_ref()
        .map(|run| &run.workflow)
        .or_else(|| current.as_ref().map(|plan| &plan.workflow))
        .unwrap_or_else(|| policies.policy(&input.workspace.root));
    if !policy.has(crate::workflow::Stage::Plan) {
        return Err(Error::Conflict("This workflow does not include a plan."));
    }
    let prior_checks = current.as_ref().map(Version::actionable_checks);
    let used = policy.next_count(
        input.automatic_rework,
        current
            .as_ref()
            .zip(prior_checks.as_deref())
            .map(|(plan, checks)| (&plan.decision, plan.automatic_revisions_used, checks)),
    )?;
    if current.is_none() && started.is_none() {
        tx.execute(
            "INSERT INTO tickets (id, repo, root) VALUES (?1, ?2, ?3)",
            params![input.ticket_id, input.workspace.repo, input.workspace.root],
        )?;
        crate::workflow::record(&tx, &input.ticket_id, commit, policy)?;
    }
    let number = current.as_ref().map_or(1, |plan| plan.number + 1);
    let id = tx.query_row(
        "INSERT INTO versions (ticket_id, number, plan, idempotency_key, previous_version,
           ticket_key, ticket_title, ticket_url, board_id, board_name, git_commit, git_branch, automatic_revisions, automatic_rework)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) RETURNING id",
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
            used,
            input.automatic_rework,
        ],
        |row| row.get(0),
    )?;
    let attachments = match supplied_attachments {
        Some(attachments) => attachments,
        None => input
            .expected_version
            .map(|id| attachments::list(&tx, RunOwner::Plan(id)))
            .transpose()?
            .unwrap_or_default(),
    };
    attachments::save(&tx, RunOwner::Plan(id), &attachments)?;
    run.save(&tx, RunOwner::Plan(id))?;
    if let Some(config) = config.filter(|_| policy.has(crate::workflow::Stage::ApprovePlan)) {
        crate::check_worker::enqueue(&tx, config, RunOwner::Plan(id), &input.workspace.root)?;
    }
    let version = get(&tx, id)?;
    tx.commit()?;
    Ok(version)
}

pub fn decide(conn: &mut Connection, id: i64, decision: Decision, reviewer: &str) -> Result<()> {
    let reviewer = validate_actor(reviewer)?;
    let (state, feedback, approval_feedback) = match decision {
        Decision::Approved { feedback } => ("approved", None, feedback),
        Decision::ChangesRequested { feedback } => ("changes_requested", Some(feedback), None),
        Decision::Pending | Decision::Cancelled { .. } => {
            return Err(Error::Invalid("Expected approval or requested changes."));
        }
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = get(&tx, id)?;
    if !version.workflow.has(crate::workflow::Stage::ApprovePlan) {
        return Err(Error::Conflict(
            "This workflow does not require plan approval.",
        ));
    }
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
          decided_at = CURRENT_TIMESTAMP, approval_feedback = ?5 WHERE id = ?4",
        params![state, feedback, reviewer, id, approval_feedback],
    )?;
    tx.commit()?;
    Ok(())
}

// A colliding fingerprint is only safe to dismiss on this exact version.
fn plan_finding_keys(
    version: i64,
    checks: &[crate::checks::Check],
) -> impl Iterator<Item = (usize, String)> {
    let mut keys = std::collections::BTreeMap::<_, Vec<_>>::new();
    for group in crate::checks::finding_groups(checks)
        .iter()
        .filter(|group| group.actionable)
    {
        keys.entry(crate::review_issues::fingerprint(group))
            .or_default()
            .push(group.id);
    }
    keys.into_iter().flat_map(move |(key, ids)| {
        let ambiguous = ids.len() > 1;
        ids.into_iter().map(move |id| {
            (
                id,
                if ambiguous {
                    format!("ambiguous:{version}:{id}")
                } else {
                    key.clone()
                },
            )
        })
    })
}

pub(crate) fn dismiss_plan_finding(
    conn: &mut Connection,
    id: i64,
    group: usize,
    reviewer: &str,
    dismissed: bool,
) -> Result<()> {
    let reviewer = validate_actor(reviewer)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = get(&tx, id)?;
    if !version.can_dismiss_findings() {
        return Err(Error::Conflict(
            "Only the latest pending plan with finished checks can change a dismissal.",
        ));
    }
    let (_, key) = plan_finding_keys(id, &version.checks)
        .find(|(candidate, _)| *candidate == group)
        .ok_or(Error::Invalid("Issue does not belong to this plan."))?;
    if dismissed {
        tx.execute("INSERT INTO plan_finding_dismissals (ticket_id, fingerprint, version_id, reviewer) VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING", params![version.ticket_id, key, id, reviewer])?;
    } else {
        tx.execute(
            "DELETE FROM plan_finding_dismissals WHERE ticket_id = ?1 AND fingerprint = ?2",
            params![version.ticket_id, key],
        )?;
    }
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
    conn.query_row(&format!("{SELECT} WHERE v.id = ?1"), [id], |row| {
        version_from_row(conn, row)
    })
    .optional()?
    .ok_or(Error::NotFound)
}

pub struct VersionEntry {
    pub submitted_at: String,
    pub id: i64,
    pub number: i64,
    pub state: String,
}

pub fn previous_plan(conn: &Connection, id: i64) -> rusqlite::Result<Option<(i64, String)>> {
    conn.query_row(
        "SELECT prior.id, prior.plan FROM versions current
         JOIN versions prior ON prior.id = current.previous_version
                            AND prior.ticket_id = current.ticket_id
         WHERE current.id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

pub fn history(conn: &Connection, ticket: &str) -> Result<Vec<VersionEntry>> {
    let mut statement = conn.prepare(
        "SELECT id, number, CASE WHEN cancelled_at IS NOT NULL THEN 'cancelled' ELSE state END, submitted_at
         FROM versions WHERE ticket_id = ?1 ORDER BY number DESC",
    )?;
    let rows = statement.query_map([ticket], |row| {
        Ok(VersionEntry {
            submitted_at: row.get(3)?,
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
        |row| version_from_row(conn, row),
    )
    .optional()?
    .ok_or(Error::NotFound)
}

pub fn pending_in_worktree(conn: &Connection, root: &str) -> Result<Version> {
    if !std::path::Path::new(root).is_absolute() || root.len() > 4096 {
        return Err(Error::Invalid(
            "Supply a canonical absolute Git worktree root.",
        ));
    }
    let mut statement = conn.prepare(
        "SELECT v.id FROM versions v JOIN tickets t ON v.ticket_id = t.id
         WHERE t.root = ?1 AND v.state = 'pending' AND v.cancelled_at IS NULL
         AND v.number = (SELECT MAX(number) FROM versions WHERE ticket_id = t.id)
         LIMIT 2",
    )?;
    let ids = statement
        .query_map([root], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    match ids.as_slice() {
        [id] => get(conn, *id),
        [] => Err(Error::Invalid(
            "No pending plan in this worktree. Supply the ticket ID to look up another plan.",
        )),
        _ => Err(Error::Conflict(
            "Multiple pending plans in this worktree. Supply the ticket ID.",
        )),
    }
}

const SELECT: &str = "SELECT v.id, v.number,
    (SELECT id FROM versions WHERE ticket_id = t.id ORDER BY number DESC LIMIT 1),
    t.id, t.repo, t.root, v.git_commit, v.plan, v.state, v.feedback, v.submitted_at, v.decided_at,
    v.ticket_key, v.ticket_title, v.ticket_url, v.board_id, v.board_name, v.submitted_by, v.reviewed_by, v.git_branch,
    v.cancelled_at, v.cancelled_by, v.cancellation_reason,
    p.requester_name, p.requester_email, p.agent_name, p.agent_version, p.agent_model,
    p.agent_session_id, p.agent_reasoning, p.mcp_client_name, p.mcp_client_version,
    w.policy, v.automatic_revisions, v.automatic_rework, v.approval_feedback
    FROM versions v JOIN tickets t ON v.ticket_id = t.id
    LEFT JOIN run_provenance p ON p.plan_version_id = v.id
    LEFT JOIN workflow_runs w ON w.ticket_id = t.id";

fn version_from_row(conn: &Connection, row: &Row<'_>) -> rusqlite::Result<Version> {
    let state: String = row.get(8)?;
    let review = match state.as_str() {
        "pending" => Decision::Pending,
        "approved" => Decision::Approved {
            feedback: row.get(35)?,
        },
        "changes_requested" => Decision::ChangesRequested {
            feedback: row.get(9)?,
        },
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    let (decision, previous_decision) = match row.get::<_, Option<String>>(20)? {
        Some(at) => (
            Decision::Cancelled {
                at,
                by: row.get(21)?,
                reason: row.get(22)?,
            },
            Some(review),
        ),
        None => (review, None),
    };
    let provenance = RunProvenance::from_row(row, 23)?;
    let id = row.get(0)?;
    let ticket = row.get_ref(3)?.as_str()?;
    let checks = crate::checks::list(conn, RunOwner::Plan(id))?;
    let mut statement =
        conn.prepare("SELECT fingerprint FROM plan_finding_dismissals WHERE ticket_id = ?1")?;
    let dismissed = statement
        .query_map([ticket], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
    let dismissed_groups = if dismissed.is_empty() {
        Default::default()
    } else {
        plan_finding_keys(id, &checks)
            .filter_map(|(id, key)| dismissed.contains(&key).then_some(id))
            .collect()
    };
    Ok(Version {
        follow_ups: crate::follow_ups::list(conn, row.get_ref(3)?.as_str()?)?,
        workflow: if matches!(row.get_ref(32)?, rusqlite::types::ValueRef::Null) {
            Default::default()
        } else {
            crate::checks::decode(row, 32)?
        },
        automatic_revisions_used: row.get(33)?,
        automatic_rework: row.get(34)?,
        checks,
        dismissed_groups,
        version: id,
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
        requester: provenance.requester,
        agent: provenance.agent,
        mcp_client: provenance.mcp_client,
        reviewed_by: row.get(18)?,
        plan: row.get(7)?,
        attachments: attachments::summaries(conn, RunOwner::Plan(row.get(0)?))?,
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
    pub completed: bool,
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
           p.requester_name, v.submitted_by, p.agent_name, v.reviewed_by,
           (v.state = 'approved' OR (v.state = 'pending' AND w.policy IS NOT NULL AND NOT EXISTS (
               SELECT 1 FROM json_each(w.policy, '$.stages') WHERE value = 'approve_plan'
           ))) AND v.cancelled_at IS NULL AND EXISTS (
               SELECT 1 FROM revisions r WHERE r.id = (
                   SELECT latest.id FROM changes c JOIN revisions latest ON latest.change_id = c.id
                   WHERE c.ticket_id = t.id ORDER BY latest.number DESC LIMIT 1
               ) AND r.plan_version_id = v.id AND (
                   (r.state = 'approved' AND r.published_pr_url IS NOT NULL)
                   OR (r.state = 'pending' AND w.policy IS NOT NULL AND NOT EXISTS (
                       SELECT 1 FROM json_each(w.policy, '$.stages') WHERE value = 'approve_revision'
                   ) AND NOT EXISTS (SELECT 1 FROM checks k WHERE (k.plan_version_id = v.id OR k.revision_id = r.id)
                       AND (k.status NOT IN ('passed', 'skipped') OR json_array_length(k.findings_json) > 0)))
               )
           )
         FROM tickets t JOIN versions v ON v.id = (
           SELECT id FROM versions WHERE ticket_id = t.id ORDER BY number DESC LIMIT 1
         ) LEFT JOIN run_provenance p ON p.plan_version_id = v.id
         LEFT JOIN workflow_runs w ON w.ticket_id = t.id ORDER BY v.id DESC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(PlanSummary {
            completed: row.get(13)?,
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
