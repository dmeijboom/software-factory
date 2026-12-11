use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::store::{self, Decision, Error, Version};

pub struct Entry {
    pub id: i64,
    pub number: i64,
    pub state: String,
}

pub struct Revision {
    pub plan: Version,
    pub history: Vec<Entry>,
    pub target_branch: String,
    pub target_sha: String,
    pub base_sha: String,
    pub head_sha: String,
    pub source_branch: Option<String>,
    pub checks_json: String,
    pub submitted_at: String,
    pub feedback: Option<String>,
    pub reviewed_by: Option<String>,
    pub decided_at: Option<String>,
}

impl Revision {
    pub fn can_decide(&self, id: i64) -> bool {
        self.history
            .first()
            .is_some_and(|entry| entry.id == id && entry.state == "pending")
            && self.plan.version == self.plan.current_version
            && self.plan.decision == Decision::Approved
            && self.plan.workspace.commit.is_some()
    }

    pub fn diff(&self) -> Result<String, &'static str> {
        crate::git::review_diff(&self.plan.workspace.root, &self.base_sha, &self.head_sha)
    }
}

pub fn latest_id(conn: &Connection, ticket: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT r.id FROM changes c JOIN revisions r ON r.change_id = c.id
         WHERE c.ticket_id = ?1 ORDER BY r.number DESC LIMIT 1",
        [ticket],
        |row| row.get(0),
    )
    .optional()
}

pub fn get(conn: &Connection, id: i64) -> Result<Revision, Error> {
    let (
        change,
        plan_id,
        target_branch,
        target_sha,
        base_sha,
        head_sha,
        source_branch,
        checks_json,
        submitted_at,
        feedback,
        reviewed_by,
        decided_at,
    ) = conn
        .query_row(
            "SELECT r.change_id, r.plan_version_id, r.target_branch, r.target_sha, r.base_sha,
                r.head_sha, r.source_branch, r.checks_json, r.submitted_at, r.feedback,
                r.reviewed_by, r.decided_at
         FROM revisions r JOIN changes c ON c.id = r.change_id
         JOIN versions v ON v.id = r.plan_version_id AND v.ticket_id = c.ticket_id
         WHERE r.id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    let mut statement = conn.prepare(
        "SELECT id, number, state FROM revisions WHERE change_id = ?1 ORDER BY number DESC",
    )?;
    let history = statement
        .query_map([change], |r| {
            Ok(Entry {
                id: r.get(0)?,
                number: r.get(1)?,
                state: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Revision {
        plan: store::get(conn, plan_id)?,
        history,
        target_branch,
        target_sha,
        base_sha,
        head_sha,
        source_branch,
        checks_json,
        submitted_at,
        feedback,
        reviewed_by,
        decided_at,
    })
}

pub fn decide(
    conn: &mut Connection,
    id: i64,
    decision: Decision,
    reviewer: &str,
) -> Result<(), Error> {
    let reviewer = store::validate_actor(reviewer)?;
    let (state, feedback) = match decision {
        Decision::Approved => ("approved", None),
        Decision::ChangesRequested { feedback } => ("changes_requested", Some(feedback)),
        _ => return Err(Error::Invalid("Expected approval or requested changes.")),
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let revision = get(&tx, id)?;
    if !revision.can_decide(id) {
        return Err(Error::Conflict(
            "Only the latest pending revision of the current approved plan can receive a decision.",
        ));
    }
    if state == "approved" && revision.diff().map_err(Error::Conflict)?.is_empty() {
        return Err(Error::Conflict(
            "No changes between the recorded base and head.",
        ));
    }
    tx.execute(
        "UPDATE revisions SET state = ?1, feedback = ?2, reviewed_by = ?3,
                              decided_at = CURRENT_TIMESTAMP WHERE id = ?4",
        params![state, feedback, reviewer, id],
    )?;
    tx.commit()?;
    Ok(())
}
