use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    agent_config::{MAX_TIMEOUT, Profile},
    checks::{Status, decode, encode},
    store::Error,
};

#[derive(Debug, Deserialize, JsonSchema, Serialize)]
pub struct Metrics {
    pub plan_submissions: u32,
    pub code_submissions: u32,
    /// Code submissions after the initial one.
    pub code_revisions: u32,
    pub automatic_plan_revisions: u32,
    pub automatic_code_revisions: u32,
    pub human_approvals: u32,
    pub human_change_requests: u32,
    pub human_plan_cancellations: u32,
    /// Recorded decisions and cancellations, not untracked human work.
    pub human_interventions: u32,
    /// Wall time through Factory recording publication (or approval for legacy backfills), including wait time.
    pub elapsed_seconds: i64,
    /// True for older runs whose clock begins at the first saved submission.
    pub elapsed_from_first_submission: bool,
    /// A legacy backfill with no publication timestamp ends at recorded approval.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub elapsed_through_approval: bool,
}

#[derive(JsonSchema, Serialize)]
pub struct Report {
    pub id: i64,
    pub revision_id: i64,
    pub pr_url: String,
    pub recorded_at: String,
    pub metrics: Metrics,
    pub status: String,
    pub report: Option<String>,
    pub error: Option<String>,
    pub model: Option<String>,
}

pub fn enqueue(
    conn: &Connection,
    revision: i64,
    pr_url: &str,
    profile: Option<&Profile>,
) -> Result<(), Error> {
    if conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM publication_reports WHERE pr_url = ?1)",
        [pr_url],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let metrics = conn.query_row(
        "WITH scope AS (
             SELECT c.ticket_id, r.change_id, r.number, w.started_at
             FROM revisions r JOIN changes c ON c.id = r.change_id
             LEFT JOIN workflow_runs w ON w.ticket_id = c.ticket_id WHERE r.id = ?1
         ), plans AS (
             SELECT COUNT(*) AS submissions, COUNT(*) FILTER (WHERE automatic_rework) AS automatic,
                    COUNT(*) FILTER (WHERE state = 'approved') AS approvals,
                    COUNT(*) FILTER (WHERE state = 'changes_requested') AS requests,
                    COUNT(cancelled_at) AS cancellations, MIN(submitted_at) AS first_at
             FROM versions JOIN scope USING (ticket_id)
         ), code AS (
             SELECT COUNT(*) AS submissions, COUNT(*) FILTER (WHERE r.automatic_rework) AS automatic,
                    COUNT(*) FILTER (WHERE r.state = 'approved') AS approvals,
                    COUNT(*) FILTER (WHERE r.state = 'changes_requested') AS requests,
                    MIN(r.submitted_at) AS first_at
             FROM revisions r JOIN scope s ON r.change_id = s.change_id AND r.number <= s.number
         )
         SELECT plans.submissions, code.submissions, plans.automatic, code.automatic,
                plans.approvals + code.approvals, plans.requests + code.requests,
                plans.cancellations, MAX(0, unixepoch() - unixepoch(COALESCE(scope.started_at,
                    MIN(COALESCE(plans.first_at, code.first_at), code.first_at)))), scope.started_at IS NULL
         FROM scope, plans, code",
        [revision],
        |row| {
            let code_submissions: u32 = row.get(1)?;
            let human_approvals = row.get::<_, u32>(4)?;
            let human_change_requests = row.get::<_, u32>(5)?;
            let human_plan_cancellations = row.get::<_, u32>(6)?;
            Ok(Metrics {
                plan_submissions: row.get(0)?, code_submissions,
                code_revisions: code_submissions.saturating_sub(1),
                automatic_plan_revisions: row.get(2)?, automatic_code_revisions: row.get(3)?,
                human_approvals, human_change_requests, human_plan_cancellations,
                human_interventions: human_approvals + human_change_requests + human_plan_cancellations,
                elapsed_seconds: row.get(7)?, elapsed_from_first_submission: row.get(8)?, elapsed_through_approval: false,
            })
        },
    )?;
    conn.execute(
        "INSERT INTO publication_reports (revision_id, pr_url, metrics_json, profile_json, status, error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![revision, pr_url, encode(&metrics)?, profile.map(encode).transpose()?,
            if profile.is_some() { "queued" } else { "skipped" },
            profile.is_none().then_some("No agent runner configured.")],
    )?;
    Ok(())
}

const REPORT_SELECT: &str = "SELECT id, revision_id, pr_url, recorded_at, metrics_json, status,
    report, error, json_extract(profile_json, '$.model') FROM publication_reports";

fn read_report(row: &rusqlite::Row<'_>) -> rusqlite::Result<Report> {
    Ok(Report {
        id: row.get(0)?,
        revision_id: row.get(1)?,
        pr_url: row.get(2)?,
        recorded_at: row.get(3)?,
        metrics: decode(row, 4)?,
        status: row.get(5)?,
        report: row.get(6)?,
        error: row.get(7)?,
        model: row.get(8)?,
    })
}

pub fn for_revision(
    conn: &Connection,
    revision: i64,
    pr_url: &str,
) -> Result<Option<Report>, Error> {
    Ok(conn
        .query_row(
            &format!("{REPORT_SELECT} WHERE pr_url = ?1 AND revision_id = ?2"),
            params![pr_url, revision],
            read_report,
        )
        .optional()?)
}

pub fn list(conn: &Connection, before: Option<i64>) -> Result<Vec<Report>, Error> {
    Ok(conn
        .prepare(&format!(
            "{REPORT_SELECT} WHERE id < COALESCE(?1, 9223372036854775807) ORDER BY id DESC LIMIT 25"
        ))?
        .query_map([before], read_report)?
        .collect::<rusqlite::Result<_>>()?)
}

#[derive(Serialize)]
struct Evidence {
    stage: String,
    round: u32,
    kind: String,
    text: String,
}

fn evidence(conn: &Connection, revision: i64) -> Result<Vec<Evidence>, Error> {
    let mut statement = conn.prepare(
        "WITH scope AS (
            SELECT r.number AS revision_number, r.change_id, p.number AS plan_number, p.ticket_id
            FROM revisions r LEFT JOIN versions p ON p.id = r.plan_version_id WHERE r.id = ?1
        ), rounds AS (
            SELECT 'plan' AS stage, v.id, v.number, v.feedback, NULL AS title
            FROM versions v JOIN scope s ON v.ticket_id = s.ticket_id AND v.number <= s.plan_number
            UNION ALL
            SELECT 'code', r.id, r.number, r.feedback, r.title
            FROM revisions r JOIN scope s ON r.change_id = s.change_id AND r.number <= s.revision_number
        ), review_checks AS (
            SELECT rounds.stage, rounds.number, c.details, c.findings_json
            FROM rounds JOIN checks c ON (rounds.stage = 'plan' AND c.plan_version_id = rounds.id)
                                       OR (rounds.stage = 'code' AND c.revision_id = rounds.id)
            WHERE c.kind = 'agent' AND c.status IN ('passed', 'failed')
        ), evidence AS (
            SELECT stage, number, 'reviewer feedback' AS kind, feedback AS text, 0 AS priority FROM rounds
            UNION ALL SELECT stage, number, 'revision title', title, 2 FROM rounds
            UNION ALL SELECT stage, number, 'check finding',
                json_extract(f.value, '$.title') || ': ' || json_extract(f.value, '$.evidence'), 1
                FROM review_checks, json_each(findings_json) f
                WHERE json_extract(f.value, '$.disposition') IS NOT 'duplicate'
            UNION ALL SELECT stage, number, 'check summary', details, 2 FROM review_checks
        )
        SELECT stage, number, kind, substr(text, 1, 900) FROM evidence
        WHERE trim(text) <> '' ORDER BY priority, number DESC, stage, kind, text LIMIT 40",
    )?;
    Ok(statement
        .query_map([revision], |row| {
            Ok(Evidence {
                stage: row.get(0)?,
                round: row.get(1)?,
                kind: row.get(2)?,
                text: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub struct Job {
    pub id: i64,
    pub root: String,
    pub base: String,
    pub head: String,
    pub pr_url: String,
    pub profile: Profile,
    pub input: serde_json::Value,
}

// Called inside the same immediate transaction as the review queue claim.
pub fn claim(conn: &Connection, limit: u32) -> Result<Option<Job>, Error> {
    let claimed = conn
        .query_row(
            "UPDATE publication_reports SET status = 'running', lease_until = unixepoch() + ?1
         WHERE id = (SELECT id FROM publication_reports WHERE status = 'queued' ORDER BY id LIMIT 1)
         AND (SELECT COUNT(*) FROM checks WHERE kind = 'agent' AND status = 'running')
           + (SELECT COUNT(*) FROM publication_reports WHERE status = 'running') < ?2
         RETURNING id, revision_id, metrics_json, profile_json",
            params![MAX_TIMEOUT + 60, limit],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    decode::<Metrics>(row, 2)?,
                    decode(row, 3)?,
                ))
            },
        )
        .optional()?;
    let Some((id, revision, metrics, profile)) = claimed else {
        return Ok(None);
    };
    let (root, base, head, pr_url) = conn.query_row(
        "SELECT t.root, r.base_sha, r.head_sha, p.pr_url
         FROM publication_reports p JOIN revisions r ON r.id = p.revision_id
         JOIN changes c ON c.id = r.change_id JOIN tickets t ON t.id = c.ticket_id
         WHERE p.id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    Ok(Some(Job {
        id,
        root,
        base,
        head,
        pr_url,
        profile,
        input: serde_json::json!({
            "metrics": metrics,
            "review_evidence": evidence(conn, revision)?,
            "final_verification": verification(conn, revision)?,
            "finding_outcomes": crate::finding_outcomes::list(conn, revision)?.into_iter().map(|issue|
                serde_json::json!({"title": issue.title, "last_seen": issue.last_seen,
                    "outcome": issue.outcome, "note": issue.note, "follow_up_linked": issue.follow_up_url.is_some()})
            ).collect::<Vec<_>>(),
        }),
    }))
}

fn verification(conn: &Connection, revision: i64) -> Result<Vec<serde_json::Value>, Error> {
    Ok(conn
        .prepare(
            "WITH RECURSIVE linked(id) AS (
            SELECT ?1 UNION
            SELECT j.value FROM linked l JOIN revisions parent ON parent.id = l.id
            JOIN revisions final ON final.id = ?1
            JOIN json_each(parent.verification_json, '$.earlier_revisions') j
            JOIN revisions prev ON prev.id = j.value AND prev.change_id = final.change_id
              AND prev.number < parent.number AND prev.head_sha = final.head_sha
            LIMIT 20
         )
         SELECT r.id, r.number, r.id = ?1, json_extract(r.verification_json, '$.note')
         FROM linked JOIN revisions r USING (id) WHERE r.verification_json IS NOT NULL
         ORDER BY r.number DESC LIMIT 6",
        )?
        .query_map([revision], |row| {
            Ok(serde_json::json!({
                "revision_id": row.get::<_, i64>(0)?, "round": row.get::<_, i64>(1)?,
                "final_revision": row.get::<_, bool>(2)?, "note": row.get::<_, String>(3)?
            }))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn finish(
    conn: &Connection,
    id: i64,
    result: Result<String, &'static str>,
) -> Result<(), Error> {
    let (status, report, error) = match result {
        Ok(report) => (Status::Passed, Some(report), None),
        Err(error) => (Status::Errored, None, Some(error)),
    };
    conn.execute(
        "UPDATE publication_reports SET status = ?2, report = ?3, error = ?4, lease_until = NULL
         WHERE id = ?1 AND status = 'running' AND lease_until > unixepoch()",
        params![id, status.as_str(), report, error],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn snapshots_planless_rework_and_legacy_timing_even_without_a_runner()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::store::Store::open(dir.path().join("reports.db"))?;
        store.run(|conn| {
            conn.execute_batch(
                "INSERT INTO tickets (id, repo, root) VALUES ('ticket', 'repo', 'root');
                 INSERT INTO workflow_runs (ticket_id, base_sha, policy) VALUES ('ticket', 'base', '{}');
                 INSERT INTO changes (id, ticket_id) VALUES (1, 'ticket');
                 INSERT INTO revisions (change_id, number, workflow_ticket_id, idempotency_key,
                     target_branch, target_sha, base_sha, head_sha, submitted_at, state, feedback,
                     reviewed_by, decided_at, automatic_rework)
                 VALUES (1, 1, 'ticket', 'one', 'main', 't', 'b', 'h1', datetime('now', '-300 seconds'),
                        'pending', NULL, NULL, NULL, 0),
                        (1, 2, 'ticket', 'two', 'main', 't', 'b', 'h2', datetime('now', '-200 seconds'),
                        'changes_requested', 'Rework', 'Reviewer', CURRENT_TIMESTAMP, 1),
                        (1, 3, 'ticket', 'three', 'main', 't', 'b', 'h3', datetime('now', '-100 seconds'),
                        'approved', NULL, 'Reviewer', CURRENT_TIMESTAMP, 0);",
            )?;
            let trail = evidence(conn, 2)?;
            assert_eq!(trail.len(), 1);
            assert_eq!((&*trail[0].kind, &*trail[0].text), ("reviewer feedback", "Rework"));
            assert!(evidence(conn, 1)?.is_empty(), "exclude later review rounds");
            let url = "https://github.com/example/agents/pull/42";
            enqueue(conn, 3, url, None)?;
            conn.execute("UPDATE revisions SET submitted_at = CURRENT_TIMESTAMP WHERE id = 1", [])?;
            enqueue(conn, 3, url, None)?;
            let reports = list(conn, None)?;
            assert_eq!(reports.len(), 1);
            let report = &reports[0];
            assert_eq!(report.status, "skipped");
            assert!(report.report.is_none());
            assert!(list(conn, Some(report.id))?.is_empty());
            let metrics = &report.metrics;
            assert_eq!(metrics.plan_submissions, 0);
            assert_eq!(metrics.code_submissions, 3);
            assert_eq!(metrics.code_revisions, 2);
            assert_eq!(metrics.automatic_code_revisions, 1);
            assert_eq!(metrics.human_approvals, 1);
            assert_eq!(metrics.human_change_requests, 1);
            assert_eq!(metrics.human_interventions, 2);
            assert!(metrics.elapsed_from_first_submission);
            assert!(metrics.elapsed_seconds >= 300);
            Ok(())
        }).await?;
        Ok(())
    }
}
