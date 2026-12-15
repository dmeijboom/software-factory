use rusqlite::{Connection, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::store::{self, Error, Version};

const MAX_UNCHANGED: u32 = 2;
const MAX_CONTINUATIONS: u32 = 8;

#[derive(Deserialize, JsonSchema)]
pub struct Report {
    pub ticket_id: String,
    pub plan_version_id: Option<i64>,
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
    let (table, key, revision) = if let Some(version) = report.plan_version_id {
        let plan = store::latest(&tx, &report.ticket_id)?;
        if plan.version != version
            || !plan.workflow.plan_ready(&plan)
            || plan.workspace.root != report.worktree_root
        {
            return Err(Error::Conflict(
                "Use the current plan cleared for implementation and its recorded worktree.",
            ));
        }
        start(&tx, &plan)?;
        let revision = tx.query_row(
            "SELECT MAX(id) FROM revisions WHERE plan_version_id = ?1",
            [version],
            |row| row.get::<_, Option<i64>>(0),
        )?;
        ("implementation_runs", "plan_version_id", revision)
    } else {
        let run = crate::workflow::load(&tx, &report.ticket_id)?.ok_or(Error::NotFound)?;
        if run.workflow.has(crate::workflow::Stage::Plan)
            || run.worktree_root != report.worktree_root
        {
            return Err(Error::Conflict(
                "Use the recorded worktree of a workflow without a plan.",
            ));
        }
        let revision = crate::revisions::latest_id(&tx, &report.ticket_id)?;
        ("workflow_runs", "ticket_id", revision)
    };
    if let Some(revision_id) = revision {
        return Ok(Action::ReviewRevision { revision_id });
    }
    let run_id: &dyn rusqlite::ToSql = match &report.plan_version_id {
        Some(id) => id,
        None => &report.ticket_id,
    };
    let action = match report.event {
        Event::TurnEnded { progress } => {
            if progress.len() != 64 || !progress.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(Error::Invalid(
                    "Supply a SHA-256 worktree progress fingerprint.",
                ));
            }
            let (last, attempts, unchanged, blocker) = tx.query_row(
                &format!("SELECT progress, continuations, unchanged, blocker FROM {table} WHERE {key} = ?1"),
                [run_id],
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
            tx.execute(&format!("UPDATE {table} SET progress = ?2, continuations = ?3, unchanged = ?4, blocker = ?5 WHERE {key} = ?1"),
                params![run_id, progress, attempt, unchanged, reason])?;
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
                &format!("UPDATE {table} SET blocker = ?2 WHERE {key} = ?1"),
                params![run_id, reason],
            )?;
            Action::Paused {
                reason: reason.into(),
            }
        }
        Event::Resume => {
            tx.execute(&format!("UPDATE {table} SET blocker = NULL, continuations = 0, unchanged = 0, progress = NULL WHERE {key} = ?1 AND blocker IS NOT NULL"), [run_id])?;
            Action::Continue { attempt: 0 }
        }
    };
    tx.commit()?;
    Ok(action)
}
