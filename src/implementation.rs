use rusqlite::{Connection, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::store::{self, Decision, Error, Version};

const MAX_UNCHANGED: u32 = 2;
const MAX_CONTINUATIONS: u32 = 8;

#[derive(Deserialize, JsonSchema)]
pub struct Report {
    pub ticket_id: String,
    pub plan_version_id: i64,
    pub worktree_root: String,
    #[serde(flatten)]
    pub event: Event,
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    TurnEnded { progress: String },
    Blocked { reason: String },
    Resume,
}

#[derive(Debug, PartialEq, Serialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Continue { attempt: u32 },
    Paused { reason: String },
    ReviewRevision { revision_id: i64 },
}

pub fn start(conn: &Connection, plan: &Version) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO implementation_runs (plan_version_id) VALUES (?1) ON CONFLICT DO NOTHING",
        [plan.version],
    )?;
    Ok(())
}

pub fn report(conn: &mut Connection, report: Report) -> Result<Action, Error> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let plan = store::latest(&tx, &report.ticket_id)?;
    if plan.version != report.plan_version_id || plan.decision != Decision::Approved {
        return Err(Error::Conflict(
            "Only the current approved plan can continue implementation.",
        ));
    }
    if plan.workspace.root != report.worktree_root || plan.workspace.commit.is_none() {
        return Err(Error::Conflict(
            "Use the worktree and Git base recorded on the approved plan.",
        ));
    }
    let revision: Option<i64> = tx.query_row(
        "SELECT MAX(id) FROM revisions WHERE plan_version_id = ?1",
        [plan.version],
        |row| row.get(0),
    )?;
    if let Some(revision_id) = revision {
        return Ok(Action::ReviewRevision { revision_id });
    }
    start(&tx, &plan)?;
    let action = match report.event {
        Event::TurnEnded { progress } => {
            if progress.len() != 64 || !progress.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(Error::Invalid(
                    "Supply a SHA-256 worktree progress fingerprint.",
                ));
            }
            let (last, attempts, unchanged, blocker) = tx.query_row(
                "SELECT progress, continuations, unchanged, blocker FROM implementation_runs WHERE plan_version_id = ?1",
                [plan.version],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, u32>(1)?, row.get::<_, u32>(2)?, row.get::<_, Option<String>>(3)?)),
            )?;
            if let Some(reason) = blocker {
                return Ok(Action::Paused { reason });
            }
            let unchanged = if last.as_deref() == Some(&progress) {
                unchanged + 1
            } else {
                0
            };
            let reason = if unchanged >= MAX_UNCHANGED {
                Some(
                    "Implementation stopped repeatedly without a worktree change or a submitted revision.",
                )
            } else if attempts >= MAX_CONTINUATIONS {
                Some(
                    "Implementation reached the automatic continuation limit without a submitted revision.",
                )
            } else {
                None
            };
            let attempt = attempts + u32::from(reason.is_none());
            tx.execute("UPDATE implementation_runs SET progress = ?2, continuations = ?3, unchanged = ?4, blocker = ?5 WHERE plan_version_id = ?1",
                params![plan.version, progress, attempt, unchanged, reason])?;
            match reason {
                Some(reason) => Action::Paused {
                    reason: reason.into(),
                },
                None => Action::Continue { attempt },
            }
        }
        Event::Blocked { reason } => {
            let reason = reason.trim();
            if reason.is_empty() || reason.len() > 512 {
                return Err(Error::Invalid(
                    "Supply a concrete blocker of at most 512 bytes.",
                ));
            }
            tx.execute(
                "UPDATE implementation_runs SET blocker = ?2 WHERE plan_version_id = ?1",
                params![plan.version, reason],
            )?;
            Action::Paused {
                reason: reason.into(),
            }
        }
        Event::Resume => {
            tx.execute("UPDATE implementation_runs SET blocker = NULL, continuations = 0, unchanged = 0, progress = NULL WHERE plan_version_id = ?1 AND blocker IS NOT NULL", [plan.version])?;
            Action::Continue { attempt: 0 }
        }
    };
    tx.commit()?;
    Ok(action)
}
