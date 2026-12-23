use crate::attachments;
use crate::checks::{self, Check, Kind};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::store::{self, ClientIdentity, Decision, Error, RunOwner, RunProvenance, Version};

pub struct Entry {
    pub published_pr_url: Option<String>,
    pub title: Option<String>,
    pub submitted_at: String,
    pub id: i64,
    pub number: i64,
    pub state: String,
    pub plan_version_id: Option<i64>,
    pub head_sha: String,
}

const SELECTED_FINDINGS: &str =
    "Address only these selected finding groups (see the reviewed revision for evidence):\n";
const REVIEWER_NOTES: &str = "\n\nReviewer notes:\n";

pub(crate) fn human_review_note(feedback: &str) -> Option<&str> {
    if feedback.starts_with(SELECTED_FINDINGS)
        || feedback.starts_with("All actionable finding groups were excluded.")
    {
        return feedback.split_once(REVIEWER_NOTES).map(|(_, note)| note);
    }
    Some(feedback)
}

fn selection_line(group: &checks::FindingGroup) -> String {
    format!("\n- Group {}: {}", group.id, group.root_cause)
}

pub struct Revision {
    pub follow_ups: Vec<crate::follow_ups::FollowUp>,
    pub plan: Option<Version>,
    pub workflow: crate::workflow::Policy,
    pub planless: bool,
    automatic_rework: bool,
    pub ticket_id: String,
    pub repo: String,
    pub root: String,
    pub adoption: Option<crate::adoption::Source>,
    pub run: RunProvenance,
    pub history: Vec<Entry>,
    pub target_branch: String,
    pub target_sha: String,
    pub base_sha: String,
    pub head_sha: String,
    pub source_branch: Option<String>,
    pub checks: Vec<Check>,
    pub fixing: bool,
    pub finding_budgets: Vec<crate::review_issues::Budget>,
    pub churn_paused: bool,
    verification: Option<Verification>,
    legacy_checks: Vec<Check>,
    pub submitted_at: String,
    pub feedback: Option<String>,
    selected_groups: Option<Vec<usize>>,
    pub reviewed_by: Option<String>,
    pub decided_at: Option<String>,
}

impl Revision {
    pub(crate) fn dismissed_group(&self, id: usize) -> bool {
        self.finding_budgets
            .iter()
            .any(|budget| budget.group_id == id && budget.dismissed)
    }

    pub(crate) fn checks_need_attention(&self) -> bool {
        self.checks.iter().any(|check| {
            check.status == checks::Status::Errored
                || (check.status == checks::Status::Failed && check.findings.is_empty())
        }) || checks::finding_groups(&self.checks)
            .iter()
            .any(|group| group.actionable && !self.dismissed_group(group.id))
    }

    pub(crate) fn selected_groups(&self, groups: &[checks::FindingGroup]) -> Option<Vec<usize>> {
        if let Some(selected) = &self.selected_groups {
            return Some(selected.clone());
        }
        // Older browser decisions only recorded the selection in generated feedback.
        let mut remaining = self.feedback.as_deref()?.strip_prefix(SELECTED_FINDINGS)?;
        let mut selected = Vec::new();
        for group in groups.iter().filter(|group| group.actionable) {
            if let Some(rest) = remaining.strip_prefix(&selection_line(group))
                && (rest.is_empty() || rest.starts_with('\n'))
            {
                selected.push(group.id);
                remaining = rest;
            }
        }
        (!selected.is_empty() && (remaining.is_empty() || remaining.starts_with(REVIEWER_NOTES)))
            .then_some(selected)
    }

    pub fn verification(&self) -> Option<Verification> {
        self.verification.clone().or_else(|| {
            if self.legacy_checks.is_empty() {
                return None;
            }
            let mut note = String::from("Previously submitted results (self-reported):\n");
            for check in &self.legacy_checks {
                note.push_str(&format!("\n- {}: {}", check.name, check.status.as_str()));
                if let Some(details) = &check.details {
                    note.push_str(": ");
                    note.push_str(details);
                }
            }
            Some(Verification {
                note,
                earlier_revisions: Vec::new(),
            })
        })
    }

    pub fn can_decide(&self, id: i64) -> bool {
        self.history
            .first()
            .is_some_and(|entry| entry.id == id && entry.state == "pending")
            && self.reviewable()
            && self.workflow.has(crate::workflow::Stage::ApproveRevision)
    }

    pub fn previous(&self, id: i64) -> Option<&Entry> {
        let index = self.history.iter().position(|entry| entry.id == id)?;
        self.history.get(index + 1)
    }

    pub fn preview(
        &self,
        base: &str,
        semantic: bool,
    ) -> Result<crate::git::ReviewPreview, &'static str> {
        crate::git::review_preview(&self.root, base, &self.head_sha, semantic)
    }

    pub fn has_changes(&self) -> Result<bool, &'static str> {
        crate::git::has_revision_changes(&self.root, &self.base_sha, &self.head_sha)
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

pub fn histories(
    conn: &Connection,
    ticket: Option<&str>,
) -> Result<std::collections::BTreeMap<String, Vec<Entry>>, Error> {
    let mut statement = conn.prepare(
        "SELECT c.ticket_id, r.id, r.number, r.state, r.plan_version_id, r.head_sha, r.submitted_at, r.title, r.published_pr_url FROM changes c
         JOIN revisions r ON r.change_id = c.id
         WHERE ?1 IS NULL OR c.ticket_id = ?1
         ORDER BY c.ticket_id, r.number DESC",
    )?;
    let rows = statement.query_map([ticket], |row| {
        Ok((
            row.get::<_, String>(0)?,
            Entry {
                id: row.get(1)?,
                number: row.get(2)?,
                state: row.get(3)?,
                plan_version_id: row.get(4)?,
                head_sha: row.get(5)?,
                submitted_at: row.get(6)?,
                title: row.get(7)?,
                published_pr_url: row.get(8)?,
            },
        ))
    })?;
    let mut histories = std::collections::BTreeMap::<_, Vec<_>>::new();
    for row in rows {
        let (ticket, entry) = row?;
        histories.entry(ticket).or_default().push(entry);
    }
    Ok(histories)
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
        submitted_at,
        feedback,
        reviewed_by,
        decided_at,
        verification,
        ticket_id,
        repo,
        root,
        adoption,
        fixing,
        policy, planless, automatic_rework, selected_groups,
    ) = conn
        .query_row(
            "SELECT r.change_id, r.plan_version_id, r.target_branch, r.target_sha, r.base_sha,
                r.head_sha, r.source_branch, r.submitted_at, COALESCE(r.approval_feedback, r.feedback),
                r.reviewed_by, r.decided_at, r.verification_json, t.id, t.repo, t.root, r.adoption_json,
                COALESCE(r.fixing_until > unixepoch(), 0),
                w.policy, r.workflow_ticket_id IS NOT NULL, r.automatic_rework, r.selected_groups_json
         FROM revisions r JOIN changes c ON c.id = r.change_id
         JOIN tickets t ON t.id = c.ticket_id
         LEFT JOIN workflow_runs w ON w.ticket_id = t.id
         WHERE r.id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    if matches!(r.get_ref(11)?, rusqlite::types::ValueRef::Null) {
                        None
                    } else {
                        Some(checks::decode(r, 11)?)
                    },
                    r.get::<_, String>(12)?,
                    r.get(13)?,
                    r.get(14)?,
                    if matches!(r.get_ref(15)?, rusqlite::types::ValueRef::Null) {
                        None
                    } else {
                        Some(checks::decode(r, 15)?)
                    },
                    r.get(16)?,
                    if matches!(r.get_ref(17)?, rusqlite::types::ValueRef::Null) { crate::workflow::Policy::default() } else { checks::decode(r, 17)? },
                    r.get(18)?, r.get(19)?,
                    if matches!(r.get_ref(20)?, rusqlite::types::ValueRef::Null) { None } else { Some(checks::decode(r, 20)?) },
                ))
            },
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    let mut statement = conn.prepare(
        "SELECT id, number, state, plan_version_id, head_sha, submitted_at, title, published_pr_url FROM revisions WHERE change_id = ?1 ORDER BY number DESC",
    )?;
    let history = statement
        .query_map([change], |r| {
            Ok(Entry {
                id: r.get(0)?,
                number: r.get(1)?,
                state: r.get(2)?,
                plan_version_id: r.get(3)?,
                head_sha: r.get(4)?,
                submitted_at: r.get(5)?,
                title: r.get(6)?,
                published_pr_url: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let (checks, legacy_checks) = checks::list(conn, RunOwner::Revision(id))?
        .into_iter()
        .partition(|check| check.kind == Kind::Agent);
    Ok(Revision {
        follow_ups: crate::follow_ups::list(conn, &ticket_id)?,
        workflow: policy,
        planless,
        automatic_rework,
        plan: plan_id.map(|id| store::get(conn, id)).transpose()?,
        ticket_id,
        repo,
        root,
        adoption,
        run: RunProvenance::for_revision(conn, id)?,
        history,
        target_branch,
        target_sha,
        base_sha,
        head_sha,
        source_branch,
        checks,
        fixing,
        finding_budgets: crate::review_issues::budgets(conn, id)?,
        churn_paused: crate::review_issues::churn_paused(conn, id)?,
        legacy_checks,
        verification,
        submitted_at,
        feedback,
        selected_groups,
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
    decide_with_groups(conn, id, decision, reviewer, None)
}

pub(crate) fn decide_with_groups(
    conn: &mut Connection,
    id: i64,
    mut decision: Decision,
    reviewer: &str,
    selected_groups: Option<&[usize]>,
) -> Result<(), Error> {
    let reviewer = store::validate_actor(reviewer)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let revision = get(&tx, id)?;
    if let Some(selected_groups) = selected_groups {
        let Decision::ChangesRequested { feedback } = &mut decision else {
            return Err(Error::Invalid(
                "Finding groups can only be selected when requesting changes.",
            ));
        };
        if crate::workflow::checking(&revision.checks) {
            return Err(Error::Conflict(
                "Wait for the finding groups before requesting grouped changes.",
            ));
        }
        let groups = checks::finding_groups(&revision.checks);
        let mut selected = if selected_groups.is_empty() {
            store::validate_feedback(feedback.trim(), revision.adoption.is_some())?;
            String::from(
                "All actionable finding groups were excluded. Address only the reviewer notes below.",
            )
        } else {
            String::from(SELECTED_FINDINGS)
        };
        for id in selected_groups {
            let group = groups
                .iter()
                .find(|group| {
                    group.id == *id && group.actionable && !revision.dismissed_group(group.id)
                })
                .ok_or(Error::Invalid("Unknown or non-actionable finding group."))?;
            selected.push_str(&selection_line(group));
        }
        if !feedback.trim().is_empty() {
            selected.push_str(REVIEWER_NOTES);
            selected.push_str(feedback.trim());
        }
        *feedback = selected;
    }
    let (state, feedback, approval_feedback) = match &decision {
        Decision::Approved { feedback } => ("approved", None, feedback.as_deref()),
        Decision::ChangesRequested { feedback } => {
            let feedback = feedback.trim();
            store::validate_feedback(feedback, revision.adoption.is_some())?;
            ("changes_requested", Some(feedback), None)
        }
        _ => return Err(Error::Invalid("Expected approval or requested changes.")),
    };
    if !revision.can_decide(id) {
        return Err(Error::Conflict(
            "Only the latest pending review can receive a decision, and any linked plan must still be approved.",
        ));
    }
    if state == "approved" && crate::workflow::checking(&revision.checks) {
        return Err(Error::Conflict(
            "Wait for the agent checks to finish before approving this revision.",
        ));
    }
    if state == "approved" && !revision.has_changes().map_err(Error::Conflict)? {
        return Err(Error::Conflict(
            "No changes between the recorded base and head.",
        ));
    }
    crate::review_issues::record(&tx, id)?;
    crate::review_issues::decide(&tx, id, state == "approved", selected_groups)?;
    tx.execute(
        "UPDATE revisions SET state = ?1, feedback = ?2, reviewed_by = ?3,
                              decided_at = CURRENT_TIMESTAMP, selected_groups_json = ?5, approval_feedback = ?6 WHERE id = ?4",
        params![state, feedback, reviewer, id, selected_groups.map(|groups| serde_json::json!(groups).to_string()), approval_feedback],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn dismiss_finding(
    conn: &mut Connection,
    id: i64,
    issue: i64,
    reviewer: &str,
    dismissed: bool,
) -> Result<(), Error> {
    let reviewer = store::validate_actor(reviewer)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let revision = get(&tx, id)?;
    if !revision.can_decide(id) || crate::workflow::checking(&revision.checks) {
        return Err(Error::Conflict(
            "Only the latest pending revision with finished checks can change a dismissal.",
        ));
    }
    if !revision
        .finding_budgets
        .iter()
        .any(|budget| budget.root_cause_id == issue)
    {
        return Err(Error::Invalid("Issue does not belong to this revision."));
    }
    crate::review_issues::set_dismissed(&tx, issue, id, &reviewer, dismissed)?;
    tx.commit()?;
    Ok(())
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct Publication {
    pub revision_id: i64,
    pub pr_url: String,
    /// Exact head SHA verified on the GitHub PR, not the merge commit.
    pub head_sha: String,
}

pub fn record_publication(
    conn: &mut Connection,
    input: Publication,
    profile: Option<&crate::agent_config::Profile>,
) -> Result<String, Error> {
    let (slug, number) = crate::adoption::pull(&input.pr_url).ok_or(Error::Invalid(
        "Use a GitHub pull request URL: https://github.com/owner/repo/pull/123.",
    ))?;
    if !crate::git::full_sha(&input.head_sha) {
        return Err(Error::Invalid("Supply the full GitHub PR head SHA."));
    }
    let pr_url = format!("https://github.com/{slug}/pull/{number}");
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let revision = get(&tx, input.revision_id)?;
    if revision.adoption.is_some()
        || !revision.reviewable()
        || !revision
            .history
            .first()
            .is_some_and(|entry| entry.id == input.revision_id && entry.state == "approved")
    {
        return Err(Error::Conflict(
            "Only the current approved Factory revision can record publication.",
        ));
    }
    if !revision.head_sha.eq_ignore_ascii_case(&input.head_sha) {
        return Err(Error::Conflict(
            "The GitHub PR head does not match the approved revision.",
        ));
    }
    let repo = crate::git::repository(&revision.repo);
    if !repo.github_checkout || !repo.name.eq_ignore_ascii_case(&slug) {
        return Err(Error::Conflict(
            "The GitHub PR repository does not match the approved revision.",
        ));
    }
    let rows = tx.execute(
        "UPDATE revisions SET published_pr_url = ?2 WHERE id = ?1
         AND (published_pr_url IS NULL OR published_pr_url = ?2)",
        params![input.revision_id, pr_url],
    )?;
    if rows == 0 {
        return Err(Error::Conflict(
            "This revision already has a different published PR.",
        ));
    }
    crate::publication_reports::enqueue(&tx, input.revision_id, &pr_url, profile)?;
    tx.commit()?;
    Ok(pr_url)
}

#[derive(Clone, Debug, PartialEq, schemars::JsonSchema, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Verification {
    /// Short Markdown note: what ran for this exact head, the outcome, and what was not verified. At most 4,096 bytes; no raw logs or secrets.
    pub note: String,
    /// Up to five earlier revision IDs for the same ticket. Link to old evidence rather than copying it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_revisions: Vec<i64>,
}

#[derive(schemars::JsonSchema, serde::Deserialize)]
pub struct Submission {
    /// True for a resubmission driven by automated findings.
    #[serde(default)]
    pub automatic_rework: bool,
    /// Stable root-cause IDs actually addressed by an automatic revision. Required for automatic rework.
    #[serde(default)]
    pub addressed_root_cause_ids: Vec<i64>,
    /// Revision history label (1–120 characters, one line). Agents should supply a fresh title based on what changed since the previous revision, or summarize the initial implementation for a first submission. If omitted, history shows the commit subject.
    pub title: Option<String>,
    /// Stable Kaneo ticket ID.
    pub ticket_id: String,
    /// Exact current approved plan version ID, not its display number.
    pub plan_version_id: Option<i64>,
    /// Canonical Git worktree root from the approved plan.
    pub worktree_root: String,
    /// Full commit SHA of Git HEAD in the clean worktree.
    pub head_sha: String,
    /// Full local or remote-tracking ref for the intended PR target, e.g. refs/remotes/origin/main.
    pub target_ref: String,
    /// Latest revision ID for this ticket, omitted for the first submission.
    pub expected_revision: Option<i64>,
    /// Unique per submission. Reuse this key with the same payload on retry.
    pub idempotency_key: String,
    /// Actual coding harness and release version. Required when calling through an MCP bridge.
    pub harness: Option<ClientIdentity>,
    /// Model used to implement or revise the code, preferably provider/model.
    pub agent_model: String,
    /// Harness session or run ID, never a path or transcript.
    pub agent_session_id: Option<String>,
    /// Effective reasoning level for this run, if the harness reports it.
    pub agent_reasoning: Option<String>,
    /// Self-reported verification for the exact submitted head, not Factory-run checks.
    pub verification: Option<Verification>,
    /// Human-only images, Markdown, and external links for this exact revision. Not carried forward.
    #[serde(default)]
    pub attachments: Vec<attachments::Input>,
    #[schemars(skip)]
    #[serde(default)]
    pub checks: Vec<Check>,
}

#[derive(schemars::JsonSchema, serde::Serialize)]
pub struct ReviewWorkflow {
    pub stages: Vec<crate::workflow::Stage>,
    pub finding_pickup: crate::workflow::FindingPickup,
}

#[derive(schemars::JsonSchema, serde::Serialize)]
pub struct Status {
    pub attachments: Vec<attachments::Summary>,
    pub follow_ups: Vec<crate::follow_ups::FollowUp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub revision_id: i64,
    pub current_revision_id: i64,
    pub number: i64,
    pub plan_version_id: Option<i64>,
    pub plan_current_and_approved: bool,
    pub workflow: ReviewWorkflow,
    pub review_current: bool,
    pub stage: &'static str,
    pub can_auto_revise: bool,
    pub finding_groups: Vec<checks::FindingGroup>,
    pub finding_budgets: Vec<crate::review_issues::Budget>,
    pub churn_paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adoption: Option<crate::adoption::Source>,
    /// Most recent recorded PR for this revision or a predecessor under the same plan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
    pub checks: Vec<Check>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<Verification>,
    pub run: RunProvenance,
    pub worktree_root: String,
    pub head_sha: String,
    pub base_sha: String,
    pub target_ref: String,
    pub target_sha: String,
    pub decision: Decision,
    pub reviewed_by: Option<String>,
}

impl Revision {
    fn current_approved_plan(&self) -> bool {
        self.plan.as_ref().is_some_and(|plan| {
            plan.version == plan.current_version
                && matches!(plan.decision, Decision::Approved { .. })
                && plan.workspace.commit.is_some()
        })
    }

    pub(crate) fn reviewable(&self) -> bool {
        self.adoption.is_some()
            || self.planless
            || self
                .plan
                .as_ref()
                .is_some_and(|plan| self.workflow.plan_ready(plan))
    }
}

pub(crate) fn status(conn: &Connection, id: i64) -> Result<Status, Error> {
    let revision = get(conn, id)?;
    revision_status(conn, id, revision)
}

fn revision_status(conn: &Connection, id: i64, revision: Revision) -> Result<Status, Error> {
    let verification = revision.verification();
    let latest = revision.history.first().ok_or(Error::NotFound)?;
    let entry = revision
        .history
        .iter()
        .find(|entry| entry.id == id)
        .ok_or(Error::NotFound)?;
    let decision = match entry.state.as_str() {
        "approved" => Decision::Approved {
            feedback: revision.feedback.clone(),
        },
        "changes_requested" => Decision::ChangesRequested {
            feedback: revision
                .feedback
                .clone()
                .ok_or(rusqlite::Error::InvalidQuery)?,
        },
        "pending" => Decision::Pending,
        _ => return Err(rusqlite::Error::InvalidQuery.into()),
    };
    let review_current = id == latest.id && revision.reviewable();
    let finished = !crate::workflow::checking(&revision.checks);
    let finding_groups = if finished {
        let mut groups = checks::finding_groups(&revision.checks);
        for group in &mut groups {
            group.actionable &= !revision.dismissed_group(group.id);
        }
        groups
    } else {
        Vec::new()
    };
    let can_auto_revise = review_current
        && revision.adoption.is_none()
        && revision.workflow.finding_pickup == crate::workflow::FindingPickup::Automatic
        && finished
        && revision
            .finding_budgets
            .iter()
            .any(|budget| budget.available())
        && decision == Decision::Pending
        && !revision.churn_paused
        && revision.workflow.max_automatic_revisions != 0;
    let stage = if !review_current {
        "superseded"
    } else {
        match &decision {
            Decision::Approved { .. } => "approved",
            Decision::ChangesRequested { .. } => "implement",
            Decision::Cancelled { .. } => "cancelled",
            Decision::Pending if !finished => "agent_review",
            Decision::Pending if can_auto_revise => "automatic_rework",
            Decision::Pending
                if revision
                    .workflow
                    .has(crate::workflow::Stage::ApproveRevision) =>
            {
                "approve_revision"
            }
            Decision::Pending if revision.checks_need_attention() => "attention",
            Decision::Pending => "complete",
        }
    };
    Ok(Status {
        attachments: attachments::summaries(conn, RunOwner::Revision(id))?,
        workflow: ReviewWorkflow {
            stages: revision.workflow.stages.clone(),
            finding_pickup: revision.workflow.finding_pickup,
        },
        review_current,
        stage,
        can_auto_revise,
        finding_groups,
        churn_paused: revision.churn_paused,
        title: entry.title.clone(),
        revision_id: id,
        current_revision_id: latest.id,
        number: entry.number,
        plan_version_id: entry.plan_version_id,
        plan_current_and_approved: revision.current_approved_plan(),
        finding_budgets: revision.finding_budgets,
        run: revision.run,
        adoption: revision.adoption,
        publication: revision
            .history
            .iter()
            .filter(|previous| {
                previous.number <= entry.number && previous.plan_version_id == entry.plan_version_id
            })
            .find_map(|previous| {
                Some(Publication {
                    revision_id: previous.id,
                    pr_url: previous.published_pr_url.clone()?,
                    head_sha: previous.head_sha.clone(),
                })
            }),
        worktree_root: revision.root,
        head_sha: revision.head_sha,
        base_sha: revision.base_sha,
        target_ref: revision.target_branch,
        target_sha: revision.target_sha,
        decision,
        reviewed_by: revision.reviewed_by,
        checks: revision.checks,
        follow_ups: revision.follow_ups,
        verification,
    })
}

pub fn latest_status(conn: &mut Connection, ticket: &str) -> Result<Option<Status>, Error> {
    let tx = conn.transaction()?;
    latest_id(&tx, ticket)?
        .map(|id| status(&tx, id))
        .transpose()
}

pub fn submit(
    conn: &mut Connection,
    input: Submission,
    worktree: crate::git::RequesterWorktree,
    harness: ClientIdentity,
    peer: ClientIdentity,
    config: Option<&crate::agent_config::Config>,
) -> Result<Status, Error> {
    use crate::git;
    let title = input.title.as_deref().map(str::trim);
    if title
        .is_some_and(|s| s.is_empty() || s.chars().count() > 120 || s.chars().any(char::is_control))
    {
        return Err(Error::Invalid(
            "Supply a single-line revision title of 1–120 characters.",
        ));
    }
    if input.idempotency_key.trim().is_empty()
        || input.idempotency_key.len() > 4096
        || input.target_ref.len() > 4096
        || input.worktree_root.len() > 4096
        || !git::full_sha(&input.head_sha)
    {
        return Err(Error::Invalid(
            "Supply a full Git head and a nonempty idempotency key.",
        ));
    }
    if input.checks.len() > 64 || input.checks.iter().any(|entry| !entry.valid_submission()) {
        return Err(Error::Invalid(
            "Submit up to 64 submitted checks with passed, failed, or skipped status, names of 1–256 bytes, and details of at most 4,096 bytes.",
        ));
    }
    if let Some(verification) = &input.verification {
        if !input.checks.is_empty()
            || verification.note.trim().is_empty()
            || verification.note.len() > 4096
        {
            return Err(Error::Invalid(
                "Supply a verification note of 1–4,096 bytes without legacy checks.",
            ));
        }
        let earlier = &verification.earlier_revisions;
        if earlier.len() > 5
            || earlier
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != earlier.len()
        {
            return Err(Error::Invalid(
                "Link up to five distinct earlier revisions.",
            ));
        }
    }
    let supplied_attachments = attachments::validate(input.attachments)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let plan;
    let started;
    let (root, plan_base, policy, workflow_ticket) = if let Some(id) = input.plan_version_id {
        plan = store::latest(&tx, &input.ticket_id)?;
        if id != plan.version || !plan.workflow.plan_ready(&plan) {
            return Err(Error::Conflict(
                "Only the current plan cleared for implementation can receive a revision.",
            ));
        }
        (
            &plan.workspace.root,
            plan.workspace
                .commit
                .as_deref()
                .ok_or(Error::Conflict("The plan has no Git base."))?,
            &plan.workflow,
            None,
        )
    } else {
        started = crate::workflow::load(&tx, &input.ticket_id)?.ok_or(Error::Conflict(
            "Start a workflow before submitting a revision without a plan.",
        ))?;
        if started.workflow.has(crate::workflow::Stage::Plan) {
            return Err(Error::Conflict("This workflow requires a plan."));
        }
        (
            &started.worktree_root,
            started.base_sha.as_str(),
            &started.workflow,
            Some(input.ticket_id.as_str()),
        )
    };
    if root != &input.worktree_root {
        return Err(Error::Conflict(
            "Submit from the approved plan’s Git worktree.",
        ));
    }
    let run = RunProvenance::new(
        worktree.identity(root)?,
        harness,
        peer,
        input.agent_model,
        input.agent_session_id,
        input.agent_reasoning,
    )?;
    let retry = tx
        .query_row(
            "SELECT r.id, (r.plan_version_id IS ?3 AND r.workflow_ticket_id IS ?8 AND r.head_sha = ?4 AND r.target_branch = ?5
                AND r.title IS ?7 AND r.number = COALESCE((SELECT prior.number + 1
                    FROM revisions prior WHERE prior.id = ?6 AND prior.change_id = r.change_id),
                    CASE WHEN ?6 IS NULL THEN 1 ELSE 0 END))
         FROM revisions r JOIN changes c ON c.id = r.change_id
         WHERE c.ticket_id = ?1 AND r.idempotency_key = ?2",
            params![
                input.ticket_id,
                input.idempotency_key,
                input.plan_version_id,
                input.head_sha,
                input.target_ref,
                input.expected_revision,
                title, workflow_ticket
            ],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()?;
    let mut targets = input.addressed_root_cause_ids;
    targets.sort_unstable();
    if input.automatic_rework == targets.is_empty()
        || targets.windows(2).any(|pair| pair[0] == pair[1])
    {
        return Err(Error::Invalid(
            "Specify distinct addressed root-cause IDs exactly when submitting automatic rework.",
        ));
    }
    if let Some((id, same_payload)) = retry {
        let saved = get(&tx, id)?;
        if !same_payload
            || attachments::list(&tx, RunOwner::Revision(id))? != supplied_attachments
            || saved.legacy_checks != input.checks
            || saved.verification != input.verification
            || saved.run.agent != run.agent
            || saved.automatic_rework != input.automatic_rework
            || (input.automatic_rework && crate::review_issues::attempted_ids(&tx, id)? != targets)
        {
            return Err(Error::Conflict(
                "This revision idempotency key was already used with a different payload.",
            ));
        }
        return revision_status(&tx, id, saved);
    }
    if latest_id(&tx, &input.ticket_id)? != input.expected_revision {
        return Err(Error::Conflict(
            "Revision changed; fetch its status before submitting.",
        ));
    }
    let prior = input
        .expected_revision
        .map(|id| status(&tx, id))
        .transpose()?;
    if policy.finding_pickup == crate::workflow::FindingPickup::Human
        && (input.automatic_rework
            || prior.as_ref().is_some_and(|prior| {
                prior.review_current
                    && prior.plan_version_id == input.plan_version_id
                    && prior.decision == Decision::Pending
                    && (crate::workflow::checking(&prior.checks)
                        || prior.finding_groups.iter().any(|group| group.actionable))
            }))
    {
        return Err(Error::Conflict(
            "This workflow requires a human decision before rework.",
        ));
    }
    if input.automatic_rework
        && !prior.as_ref().is_some_and(|prior| {
            prior.plan_version_id == input.plan_version_id
                && prior.can_auto_revise
                && targets.iter().all(|id| {
                    prior
                        .finding_budgets
                        .iter()
                        .any(|budget| budget.root_cause_id == *id && budget.available())
                })
        })
    {
        return Err(Error::Conflict(
            "Automatic rework requires finished, current findings with available retry budgets.",
        ));
    }
    if let Some(verification) = &input.verification {
        for id in &verification.earlier_revisions {
            if !tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM revisions r JOIN changes c ON c.id = r.change_id
                                WHERE r.id = ?1 AND c.ticket_id = ?2)",
                params![id, input.ticket_id],
                |row| row.get::<_, bool>(0),
            )? {
                return Err(Error::Invalid(
                    "Verification can link only to earlier revisions for this ticket.",
                ));
            }
        }
    }
    let verification_json = input
        .verification
        .as_ref()
        .map(checks::encode)
        .transpose()?;
    let snapshot = git::snapshot(root, plan_base, &input.head_sha, &input.target_ref)?;
    if !git::has_revision_changes(root, &snapshot.base, &input.head_sha).map_err(Error::Invalid)? {
        return Err(Error::Invalid(
            "No changes between the target merge base and worktree HEAD.",
        ));
    }
    tx.execute(
        "INSERT INTO changes (ticket_id) VALUES (?1) ON CONFLICT(ticket_id) DO NOTHING",
        [&input.ticket_id],
    )?;
    let id = tx.query_row(
        "INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key, target_branch,
          target_sha, base_sha, head_sha, source_branch, verification_json, title, workflow_ticket_id, automatic_rework)
         SELECT c.id, COALESCE((SELECT MAX(number) FROM revisions WHERE change_id = c.id), 0) + 1,
                ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12 FROM changes c WHERE c.ticket_id = ?1 RETURNING id",
        params![
            input.ticket_id,
            input.plan_version_id,
            input.idempotency_key,
            input.target_ref,
            snapshot.target,
            snapshot.base,
            input.head_sha,
            snapshot.source,
            verification_json, title, workflow_ticket, input.automatic_rework,
        ],
        |row| row.get(0),
    )?;
    attachments::save(&tx, RunOwner::Revision(id), &supplied_attachments)?;
    run.save(&tx, RunOwner::Revision(id))?;
    checks::save_submitted(&tx, RunOwner::Revision(id), &input.checks)?;
    git::retain_snapshot(root, &[&snapshot.target, &snapshot.base, &input.head_sha])?;
    if let Some(config) = config.filter(|_| policy.has(crate::workflow::Stage::AgentReview)) {
        crate::check_worker::enqueue(&tx, config, RunOwner::Revision(id), root)?;
    }
    if let Some(prior) = input.expected_revision {
        crate::review_issues::attempts(&tx, prior, id, &targets, input.automatic_rework)?;
    }
    crate::review_issues::record(&tx, id)?;
    let submitted = status(&tx, id)?;
    tx.commit()?;
    Ok(submitted)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    Fixing,
    Waiting,
}

pub fn record_activity(
    conn: &mut Connection,
    ticket: &str,
    id: i64,
    activity: Activity,
) -> Result<(), Error> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let revision = get(&tx, id)?;
    if revision.ticket_id != ticket
        || !revision.reviewable()
        || !revision
            .history
            .first()
            .is_some_and(|entry| entry.id == id && entry.state == "pending")
    {
        return Ok(());
    }
    // Pi renews this lease with each long poll (20 seconds plus reconnect time).
    tx.execute(
        "UPDATE revisions SET fixing_until = CASE WHEN ?2 THEN unixepoch() + 60 END WHERE id = ?1",
        (id, matches!(activity, Activity::Fixing)),
    )?;
    tx.commit()?;
    Ok(())
}

pub async fn wait(
    store: &store::Store,
    ticket: String,
    id: i64,
    check_cursor: Option<String>,
    duration: std::time::Duration,
) -> Result<Status, Error> {
    let ticket = std::sync::Arc::<str>::from(ticket);
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        let ticket = ticket.clone();
        let current = store.run(move |conn| latest_status(conn, &ticket)).await?;
        let current = current
            .filter(|status| status.revision_id == id && status.review_current)
            .ok_or(Error::Conflict(
                "The revision or its workflow is no longer current for review.",
            ))?;
        if current.decision != Decision::Pending
            || current.stage == "complete"
            || (current.stage == "attention" && !current.can_auto_revise)
            || check_cursor
                .as_deref()
                .is_some_and(|cursor| cursor != checks::cursor(&current.checks))
            || tokio::time::Instant::now() >= deadline
        {
            return Ok(current);
        }
        tokio::time::sleep_until(
            deadline.min(tokio::time::Instant::now() + std::time::Duration::from_secs(1)),
        )
        .await;
    }
}
