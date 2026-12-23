use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    checks::{Check, Kind, Status},
    git::{self, RequesterWorktree},
    store::{self, Decision, Error},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Plan,
    ApprovePlan,
    Implement,
    AgentReview,
    ApproveRevision,
}

const ORDER: [Stage; 5] = [
    Stage::Plan,
    Stage::ApprovePlan,
    Stage::Implement,
    Stage::AgentReview,
    Stage::ApproveRevision,
];

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FindingPickup {
    #[default]
    Automatic,
    Human,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, JsonSchema)]
pub struct Policy {
    pub stages: Vec<Stage>,
    pub max_automatic_revisions: u32,
    #[serde(default)]
    pub finding_pickup: FindingPickup,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            stages: ORDER.to_vec(),
            max_automatic_revisions: 5,
            finding_pickup: FindingPickup::Automatic,
        }
    }
}

impl Policy {
    pub fn has(&self, stage: Stage) -> bool {
        self.stages.contains(&stage)
    }

    pub fn plan_ready(&self, plan: &store::Version) -> bool {
        plan.current_version == plan.version
            && plan.workspace.commit.is_some()
            && (matches!(plan.decision, Decision::Approved { .. })
                || (!self.has(Stage::ApprovePlan) && plan.decision == Decision::Pending))
    }

    pub fn next_count(
        &self,
        automatic: bool,
        previous: Option<(&Decision, u32, &[Check])>,
    ) -> Result<u32, Error> {
        let pending = previous.filter(|(decision, _, _)| **decision == Decision::Pending);
        if automatic && pending.is_none_or(|(_, used, checks)| !self.can_auto_revise(used, checks))
        {
            return Err(Error::Conflict(
                "Automatic rework requires finished actionable checks and remaining workflow budget.",
            ));
        }
        Ok(pending.map_or(0, |(_, used, _)| used + u32::from(automatic)))
    }

    pub fn can_auto_revise(&self, used: u32, checks: &[Check]) -> bool {
        used < self.max_automatic_revisions
            && !checking(checks)
            && checks.iter().any(|check| {
                check.kind == Kind::Agent
                    && check.status == Status::Failed
                    && check
                        .findings
                        .iter()
                        .any(|finding| finding.disposition.needs_action())
            })
    }
}

pub fn checking(checks: &[Check]) -> bool {
    checks
        .iter()
        .any(|check| check.kind == Kind::Agent && check.status.pending())
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    stages: Option<Vec<Stage>>,
    max_automatic_revisions: Option<u32>,
    finding_pickup: Option<FindingPickup>,
    repositories: BTreeMap<String, Override>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    stages: Option<Vec<Stage>>,
    max_automatic_revisions: Option<u32>,
    finding_pickup: Option<FindingPickup>,
}

#[derive(Debug, Default)]
pub struct Config {
    default: Policy,
    repositories: BTreeMap<crate::agent_config::Repository, Policy>,
}

impl Config {
    pub fn load(settings: Settings) -> anyhow::Result<Self> {
        fn merge(
            base: &Policy,
            stages: Option<Vec<Stage>>,
            limit: Option<u32>,
            pickup: Option<FindingPickup>,
        ) -> anyhow::Result<Policy> {
            let stages = stages.unwrap_or_else(|| base.stages.clone());
            let ordered: Vec<_> = ORDER
                .into_iter()
                .filter(|stage| stages.contains(stage))
                .collect();
            ensure!(
                stages == ordered && stages.contains(&Stage::Implement),
                "workflow stages must follow plan, approve_plan, implement, agent_review, approve_revision; implement is required"
            );
            ensure!(
                !stages.contains(&Stage::ApprovePlan) || stages.contains(&Stage::Plan),
                "approve_plan requires plan"
            );
            let max_automatic_revisions = limit.unwrap_or(base.max_automatic_revisions);
            ensure!(
                max_automatic_revisions <= 10,
                "max_automatic_revisions must be 0–10"
            );
            let finding_pickup = pickup.unwrap_or(base.finding_pickup);
            ensure!(
                finding_pickup != FindingPickup::Human
                    || !stages.contains(&Stage::AgentReview)
                    || stages.contains(&Stage::ApproveRevision),
                "human finding pickup requires approve_revision with agent_review"
            );
            Ok(Policy {
                stages,
                max_automatic_revisions,
                finding_pickup,
            })
        }
        let default = merge(
            &Policy::default(),
            settings.stages,
            settings.max_automatic_revisions,
            settings.finding_pickup,
        )?;
        let mut repositories = BTreeMap::new();
        for (selector, value) in settings.repositories {
            let policy = merge(
                &default,
                value.stages,
                value.max_automatic_revisions,
                value.finding_pickup,
            )
            .with_context(|| format!("workflow override for {selector}"))?;
            ensure!(
                repositories
                    .insert(crate::agent_config::repository_selector(&selector)?, policy)
                    .is_none(),
                "duplicate workflow repository: {selector}"
            );
        }
        Ok(Self {
            default,
            repositories,
        })
    }

    pub fn policy(&self, root: &str) -> &Policy {
        use crate::agent_config::Repository;
        if self.repositories.is_empty() {
            return &self.default;
        }
        let Some(dir) = git::common_dir(Path::new(root)) else {
            return &self.default;
        };
        self.repositories
            .get(&Repository::Local(dir.clone()))
            .or_else(|| {
                self.repositories
                    .get(&Repository::Github(git::github_origin(&dir)?))
            })
            .unwrap_or(&self.default)
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct Start {
    pub ticket_id: String,
    pub workspace: store::Workspace,
}

#[derive(Serialize, JsonSchema)]
pub struct Run {
    pub ticket_id: String,
    pub worktree_root: String,
    pub base_sha: String,
    pub workflow: Policy,
}

pub fn load(conn: &Connection, ticket: &str) -> Result<Option<Run>, Error> {
    Ok(conn.query_row(
        "SELECT t.root, w.base_sha, w.policy FROM workflow_runs w JOIN tickets t ON t.id = w.ticket_id WHERE t.id = ?1",
        [ticket], |row| Ok(Run { ticket_id: ticket.into(), worktree_root: row.get(0)?, base_sha: row.get(1)?, workflow: crate::checks::decode(row, 2)? }),
    ).optional()?)
}

pub fn record(conn: &Connection, ticket: &str, base: &str, policy: &Policy) -> Result<(), Error> {
    conn.execute("INSERT INTO workflow_runs (ticket_id, base_sha, policy, started_at) VALUES (?1, ?2, ?3, CURRENT_TIMESTAMP) ON CONFLICT(ticket_id) DO NOTHING", params![ticket, base, crate::checks::encode(policy)?])?;
    Ok(())
}

pub fn start(
    conn: &mut Connection,
    input: Start,
    source: RequesterWorktree,
    config: &Config,
) -> Result<Run, Error> {
    let Start {
        ticket_id,
        workspace,
    } = input;
    if [&ticket_id, &workspace.root, &workspace.repo]
        .into_iter()
        .any(|s| s.trim().is_empty() || s.len() > 4096)
    {
        return Err(Error::Invalid("Supply a ticket and Git workspace."));
    }
    source.validate(&workspace.root)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing = tx
        .query_row(
            "SELECT root, repo FROM tickets WHERE id = ?1",
            [&ticket_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((root, repo)) = existing {
        if root != workspace.root || repo != workspace.repo {
            return Err(Error::Conflict(
                "Ticket is bound to another repository or Git worktree.",
            ));
        }
        if let Some(run) = load(&tx, &ticket_id)? {
            return Ok(run);
        }
        let plan = store::latest(&tx, &ticket_id).map_err(|error| match error {
            Error::NotFound => Error::Conflict("This ticket uses the adopted PR workflow."),
            error => error,
        })?;
        // Existing plans keep the workflow that was in force before configurable stages.
        return Ok(Run {
            ticket_id,
            worktree_root: root,
            base_sha: plan.workspace.commit.unwrap_or_default(),
            workflow: Policy::default(),
        });
    }
    let head = git::worktree_head(&workspace.root)?;
    if workspace.commit.as_deref() != Some(&head) {
        return Err(Error::Conflict(
            "Workflow base must match the current worktree HEAD.",
        ));
    }
    tx.execute(
        "INSERT INTO tickets (id, repo, root) VALUES (?1, ?2, ?3)",
        params![ticket_id, workspace.repo, workspace.root],
    )?;
    let policy = config.policy(&workspace.root).clone();
    record(&tx, &ticket_id, &head, &policy)?;
    git::retain_snapshot(&workspace.root, &[&head])?;
    tx.commit()?;
    Ok(Run {
        ticket_id,
        worktree_root: workspace.root,
        base_sha: head,
        workflow: policy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_pickup_is_saved_and_requires_a_revision_gate() -> anyhow::Result<()> {
        let settings = toml::from_str("finding_pickup = 'human'")?;
        assert_eq!(
            Config::load(settings)?.default.finding_pickup,
            FindingPickup::Human
        );
        let settings =
            toml::from_str("finding_pickup = 'human'\nstages = ['implement', 'agent_review']")?;
        assert!(Config::load(settings).is_err());
        let old_policy: Policy =
            serde_json::from_str(r#"{"stages":["implement"],"max_automatic_revisions":5}"#)?;
        assert_eq!(old_policy.finding_pickup, FindingPickup::Automatic);
        Ok(())
    }

    #[test]
    fn automatic_round_requires_actionable_results_and_resets_after_human_feedback()
    -> anyhow::Result<()> {
        let policy = Policy {
            max_automatic_revisions: 1,
            ..Policy::default()
        };
        let failed: Check = serde_json::from_value(serde_json::json!({
            "name": "review", "kind": "agent", "status": "failed", "findings": [{
                "title": "Missing check", "severity": "medium", "evidence": "The validation is missing."
            }]
        }))?;
        let checks = [failed];
        let pending = Decision::Pending;
        assert_eq!(policy.next_count(true, Some((&pending, 0, &checks)))?, 1);
        assert!(
            policy
                .next_count(true, Some((&pending, 1, &checks)))
                .is_err()
        );
        assert!(policy.next_count(true, Some((&pending, 0, &[]))).is_err());
        assert_eq!(policy.next_count(false, Some((&pending, 1, &checks)))?, 1);
        let feedback = Decision::request_changes("Add a case")?;
        assert_eq!(policy.next_count(false, Some((&feedback, 1, &checks)))?, 0);
        assert!(
            policy
                .next_count(true, Some((&feedback, 0, &checks)))
                .is_err()
        );
        Ok(())
    }
}
