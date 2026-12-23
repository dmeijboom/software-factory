use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    checks::{self, Check, FindingGroup, Kind, Status},
    store::{Error, RunOwner},
};

#[derive(Debug, JsonSchema, Serialize)]
pub struct Budget {
    pub group_id: usize,
    pub root_cause_id: i64,
    pub classification: String,
    pub human_decision: Option<String>,
    pub dismissed: bool,
    pub attempts: u32,
    pub budget: u32,
}

impl Budget {
    pub fn available(&self) -> bool {
        !self.dismissed
            && self.human_decision.as_deref() != Some("accepted")
            && self.attempts < self.budget
    }
}

pub(crate) fn fingerprint(group: &FindingGroup) -> String {
    let finding = &group.reports[0].finding;
    if let Some(key) = &finding.root_cause_key {
        return format!("key:{key}");
    }
    legacy_fingerprint(group)
}

fn legacy_fingerprint(group: &FindingGroup) -> String {
    let finding = &group.reports[0].finding;
    let cause = group.root_cause.to_lowercase();
    let cause = cause.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("legacy:{}:{cause}", finding.path.as_deref().unwrap_or(""))
}

// Called in the same write transaction as check finalization, or when seeding an
// existing review. Never infer a fix solely from a report disappearing.
pub fn record(conn: &Connection, revision: i64) -> Result<(), Error> {
    let Some(change) = conn
        .query_row(
            "SELECT change_id FROM revisions WHERE id = ?1
         AND NOT EXISTS (SELECT 1 FROM review_issue_rounds WHERE revision_id = ?1)
         AND NOT EXISTS (SELECT 1 FROM revisions later WHERE later.change_id = revisions.change_id AND later.id > ?1)",
            [revision],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    let checks = checks::list(conn, RunOwner::Revision(revision))?;
    if checks.iter().any(|check| check.status.pending()) {
        return Ok(());
    }
    let groups = checks::finding_groups(&checks);
    let mut keys = BTreeMap::<_, Vec<_>>::new();
    let mut legacy_counts = BTreeMap::<_, usize>::new();
    for group in groups.iter().filter(|group| group.actionable) {
        keys.entry(fingerprint(group)).or_default().push(group);
        *legacy_counts.entry(legacy_fingerprint(group)).or_default() += 1;
    }
    for (group, key) in keys.into_iter().flat_map(|(key, groups)| {
        let ambiguous = groups.len() > 1;
        groups
            .into_iter()
            .map(move |group| (group, (!ambiguous).then(|| key.clone())))
    }) {
        // A collision isn't evidence that either finding inherited this ID or budget.
        let ambiguous = key.is_none();
        let key = key.unwrap_or_else(|| format!("ambiguous:{revision}:{}", group.id));
        if key.starts_with("key:") {
            let legacy = legacy_fingerprint(group);
            if legacy_counts[&legacy] == 1 {
                conn.execute(
                    "UPDATE review_issues SET fingerprint = ?3 WHERE change_id = ?1 AND fingerprint = ?2
                     AND NOT EXISTS (SELECT 1 FROM review_issues WHERE change_id = ?1 AND fingerprint = ?3)",
                    params![change, legacy, key],
                )?;
            }
        }
        let cause: i64 = conn.query_row(
            "INSERT INTO review_issues(change_id, fingerprint) VALUES (?1, ?2)
             ON CONFLICT(change_id, fingerprint) DO UPDATE SET fingerprint = excluded.fingerprint RETURNING id",
            params![change, key], |row| row.get(0),
        )?;
        let prior = conn.query_row(
            "SELECT id, verified_revision FROM review_issue_occurrences WHERE cause_id = ?1 ORDER BY id DESC LIMIT 1",
            [cause], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
        ).optional()?;
        let (occurrence, classification) = if let Some((id, None)) = prior {
            (id, "known")
        } else {
            (conn.query_row(
                "INSERT INTO review_issue_occurrences(cause_id, opened_revision, budget) VALUES (?1, ?2, ?3) RETURNING id",
                params![cause, revision, if ambiguous { 0 } else { 3 }], |row| row.get::<_, i64>(0),
            )?, if ambiguous { "ambiguous" } else if prior.is_some() { "recurring" } else { "new" })
        };
        let sources: BTreeSet<_> = group
            .reports
            .iter()
            .map(|report| &report.source.check)
            .collect();
        conn.execute(
            "INSERT INTO review_issue_reports VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                revision,
                group.id as i64,
                occurrence,
                classification,
                serde_json::json!(sources).to_string(),
                group.root_cause
            ],
        )?;
    }
    let verified = verify(conn, revision, &checks, &groups)?;
    let budgets = budgets(conn, revision)?;
    let actionable = budgets.iter().filter(|row| !row.dismissed).count();
    let introduced = budgets
        .iter()
        .filter(|row| !row.dismissed && matches!(row.classification.as_str(), "new" | "recurring"))
        .count();
    // Three consecutive automated results dominated by new/recurring findings,
    // without more verified fixes than introductions. A human decision breaks the streak.
    conn.execute(
        "INSERT INTO review_issue_rounds VALUES (?1, ?2, ?3, ?4, 0)",
        params![
            revision,
            introduced as i64,
            actionable as i64,
            verified as i64
        ],
    )?;
    conn.execute(
        "UPDATE review_issue_rounds SET churn_paused = (
            SELECT count(*) = 3 AND min(automatic_rework AND introduced * 2 > actionable AND introduced >= verified)
            FROM (SELECT automatic_rework, introduced, actionable, verified FROM review_issue_rounds q
                  JOIN revisions r ON r.id = q.revision_id WHERE r.change_id = ?2 AND r.id <= ?1
                    AND r.id > coalesce((SELECT max(id) FROM revisions WHERE change_id = ?2 AND reviewed_by IS NOT NULL AND id < ?1), 0)
                  ORDER BY r.number DESC LIMIT 3)
         ) WHERE revision_id = ?1", params![revision, change],
    )?;
    Ok(())
}

fn verify(
    conn: &Connection,
    revision: i64,
    checks: &[Check],
    groups: &[FindingGroup],
) -> Result<usize, Error> {
    let reported: BTreeSet<_> = groups.iter().map(fingerprint).collect();
    let passed: BTreeSet<_> = checks
        .iter()
        .filter(|check| check.kind == Kind::Agent && check.status == Status::Passed)
        .map(|check| check.name.as_str())
        .collect();
    let mut stmt = conn.prepare(
        "SELECT o.id, c.fingerprint, p.source_checks FROM review_issue_attempts a
         JOIN review_issue_occurrences o ON o.id = a.occurrence_id JOIN review_issues c ON c.id = o.cause_id
         JOIN review_issue_reports p ON p.occurrence_id = o.id AND p.revision_id = (
             SELECT max(revision_id) FROM review_issue_reports WHERE occurrence_id = o.id AND revision_id < ?1
         ) WHERE a.revision_id = ?1 AND o.verified_revision IS NULL
             AND NOT EXISTS (SELECT 1 FROM review_issue_dismissals d WHERE d.issue_id = c.id)",
    )?;
    let mut verified = 0;
    for row in stmt.query_map([revision], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            checks::decode::<Vec<String>>(row, 2)?,
        ))
    })? {
        let (occurrence, key, sources) = row?;
        if !key.starts_with("ambiguous:")
            && !reported.contains(&key)
            && sources
                .iter()
                .all(|source| passed.contains(source.as_str()))
        {
            verified += conn.execute(
                "UPDATE review_issue_occurrences SET verified_revision = ?1 WHERE id = ?2",
                params![revision, occurrence],
            )?;
        }
    }
    Ok(verified)
}

pub fn budgets(conn: &Connection, revision: i64) -> Result<Vec<Budget>, Error> {
    Ok(conn
        .prepare(
            "SELECT p.group_id, o.cause_id, p.classification, d.decision,
                (SELECT count(*) FROM review_issue_attempts a WHERE a.occurrence_id = o.id
                 AND a.revision_id <= ?1 AND a.revision_id > coalesce((
                    SELECT max(revision_id) FROM review_issue_decisions
                    WHERE occurrence_id = o.id AND revision_id <= ?1 AND decision = 'requested'
                 ), 0)), coalesce(d.budget, o.budget),
                EXISTS (SELECT 1 FROM review_issue_dismissals WHERE issue_id = o.cause_id)
         FROM review_issue_reports p JOIN review_issue_occurrences o ON o.id = p.occurrence_id
         LEFT JOIN review_issue_decisions d ON d.occurrence_id = o.id AND d.revision_id = (
            SELECT max(revision_id) FROM review_issue_decisions WHERE occurrence_id = o.id AND revision_id <= ?1
         ) WHERE p.revision_id = ?1 ORDER BY p.group_id",
        )?
        .query_map([revision], |row| {
            Ok(Budget {
                group_id: row.get::<_, u32>(0)? as usize,
                root_cause_id: row.get(1)?,
                classification: row.get(2)?,
                human_decision: row.get(3)?,
                attempts: row.get(4)?,
                budget: row.get(5)?,
                dismissed: row.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn churn_paused(conn: &Connection, revision: i64) -> Result<bool, Error> {
    Ok(conn
        .query_row(
            "SELECT churn_paused FROM review_issue_rounds WHERE revision_id = ?1",
            [revision],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

pub fn decide(
    conn: &Connection,
    revision: i64,
    approved: bool,
    selected: Option<&[usize]>,
) -> Result<(), Error> {
    for row in budgets(conn, revision)? {
        if row.dismissed {
            continue;
        }
        let (decision, budget) = if approved {
            ("accepted", row.budget)
        } else if selected.is_some_and(|ids| ids.contains(&row.group_id)) {
            ("requested", 10)
        } else {
            continue;
        };
        conn.execute(
            "INSERT INTO review_issue_decisions SELECT ?1, occurrence_id, ?3, ?4 FROM review_issue_reports WHERE revision_id = ?1 AND group_id = ?2",
            params![revision, row.group_id as i64, decision, budget],
        )?;
    }
    Ok(())
}

pub fn attempts(
    conn: &Connection,
    prior: i64,
    revision: i64,
    targets: &[i64],
    automatic: bool,
) -> Result<(), Error> {
    if automatic {
        for cause in targets {
            conn.execute(
                "INSERT INTO review_issue_attempts SELECT ?2, o.id FROM review_issue_reports p JOIN review_issue_occurrences o ON o.id = p.occurrence_id
                 WHERE p.revision_id = ?1 AND o.cause_id = ?3", params![prior, revision, cause],
            )?;
        }
    } else {
        conn.execute(
            "INSERT INTO review_issue_attempts SELECT ?2, occurrence_id FROM review_issue_decisions WHERE revision_id = ?1 AND decision = 'requested'",
            params![prior, revision],
        )?;
    }
    Ok(())
}

pub fn attempted_ids(conn: &Connection, revision: i64) -> Result<Vec<i64>, Error> {
    Ok(conn.prepare("SELECT o.cause_id FROM review_issue_attempts a JOIN review_issue_occurrences o ON o.id = a.occurrence_id WHERE a.revision_id = ?1 ORDER BY o.cause_id")?
        .query_map([revision], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

pub fn record_check(conn: &Connection, check: i64) -> Result<(), Error> {
    if let Some(revision) = conn.query_row(
        "SELECT revision_id FROM checks WHERE id = ?1",
        [check],
        |row| row.get::<_, Option<i64>>(0),
    )? {
        record(conn, revision)?;
    }
    Ok(())
}

pub fn seed(conn: &Connection) -> anyhow::Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, state, selected_groups_json FROM revisions
        WHERE id IN (SELECT max(id) FROM revisions GROUP BY change_id)
          AND NOT EXISTS (SELECT 1 FROM review_issue_rounds WHERE revision_id = revisions.id)",
    )?;
    for row in stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })? {
        let (id, state, selected) = row?;
        record(conn, id)?;
        let selected = selected
            .as_deref()
            .map(serde_json::from_str::<Vec<usize>>)
            .transpose()?;
        decide(conn, id, state == "approved", selected.as_deref())?;
    }
    Ok(())
}

// Only evidence and canonical keys go to the grouping agent, never the retry budget.
pub fn matching_context(conn: &Connection, revision: i64) -> Result<Vec<serde_json::Value>, Error> {
    Ok(conn.prepare(
        "SELECT substr(i.fingerprint, 5), p.title,
                EXISTS (SELECT 1 FROM review_issue_dismissals d WHERE d.issue_id = i.id AND d.revision_id < ?1)
         FROM review_issues i
         JOIN revisions r ON r.id = ?1 AND r.change_id = i.change_id
         JOIN review_issue_reports p ON p.rowid = (
             SELECT reports.rowid FROM review_issue_reports reports
             JOIN review_issue_occurrences o ON o.id = reports.occurrence_id
             WHERE o.cause_id = i.id AND reports.revision_id < ?1 ORDER BY reports.revision_id DESC LIMIT 1
         ) WHERE i.fingerprint LIKE 'key:%' ORDER BY p.revision_id DESC, i.id DESC LIMIT 100",
    )?.query_map([revision], |row| Ok(serde_json::json!({"key": row.get::<_, String>(0)?, "title": row.get::<_, String>(1)?, "dismissed": row.get::<_, bool>(2)?})))?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(conn: &Connection) -> Result<(), Error> {
        conn.execute_batch(
            "INSERT INTO tickets(id, repo, root) VALUES ('ticket', 'repo', '/test');
             INSERT INTO changes(id, ticket_id) VALUES (1, 'ticket');
             INSERT INTO workflow_runs(ticket_id, base_sha, policy) VALUES ('ticket', 'base', '{}');",
        )?;
        Ok(())
    }

    fn revision(conn: &Connection, id: i64, auto: bool) -> Result<(), Error> {
        conn.execute(
            "INSERT INTO revisions(id, change_id, number, idempotency_key, target_branch, target_sha,
                                   base_sha, head_sha, workflow_ticket_id, automatic_rework)
             VALUES (?1, 1, ?1, ?1, 'main', 'base', 'base', ?1, 'ticket', ?2)", params![id, auto],
        )?;
        Ok(())
    }

    fn review(conn: &Connection, id: i64, status: &str, keys: &[&str]) -> Result<(), Error> {
        let findings: Vec<_> = keys.iter().map(|key| serde_json::json!({
            "title": format!("Report on revision {id}"), "evidence": "evidence", "severity": "medium",
            "root_cause_key": key, "path": "test.rs", "line": id,
        })).collect();
        conn.execute(
            "INSERT INTO checks(revision_id, kind, name, status, profile_json, git_dir, findings_json, adr_paths_json)
             VALUES (?1, 'agent', 'check', ?2, '{}', '/test', ?3, '[]')", params![id, status, serde_json::json!(findings).to_string()],
        )?;
        record(conn, id)
    }

    #[tokio::test]
    async fn retries_follow_issue_identity_and_human_decisions() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db = crate::store::Store::open(dir.path().join("reviews.sqlite"))?;
        db.run(|conn| {
            fixture(conn)?;
            const ISSUE: &str = "component|invariant|mechanism";
            revision(conn, 1, false)?;
            review(conn, 1, "failed", &[ISSUE])?;
            let first = &budgets(conn, 1)?[0];
            assert_eq!(first.classification, "new");
            assert_eq!((first.attempts, first.budget), (0, 3));
            let issue = first.root_cause_id;
            for id in 2..=4 {
                revision(conn, id, true)?;
                attempts(conn, id - 1, id, &[issue], true)?;
                review(conn, id, "failed", &[ISSUE])?;
                let current = &budgets(conn, id)?[0];
                assert_eq!(current.root_cause_id, issue);
                assert_eq!(current.classification, "known");
                assert_eq!(current.available(), id < 4);
                assert!(!churn_paused(conn, id)?);
            }
            decide(conn, 4, false, Some(&[1]))?;
            let requested = &budgets(conn, 4)?[0];
            assert_eq!(requested.human_decision.as_deref(), Some("requested"));
            assert_eq!((requested.attempts, requested.budget), (0, 10));
            revision(conn, 5, false)?;
            attempts(conn, 4, 5, &[], false)?;
            review(conn, 5, "errored", &[])?;
            revision(conn, 6, false)?;
            review(conn, 6, "failed", &[ISSUE])?;
            let not_verified = &budgets(conn, 6)?[0];
            assert_eq!((not_verified.attempts, not_verified.budget), (1, 10));
            revision(conn, 7, true)?;
            attempts(conn, 6, 7, &[issue], true)?;
            review(conn, 7, "passed", &[])?;
            revision(conn, 8, false)?;
            review(conn, 8, "failed", &[ISSUE, "other|constraint|error"])?;
            let current = budgets(conn, 8)?;
            assert_eq!(current[0].root_cause_id, issue);
            assert_eq!(current[0].classification, "recurring");
            assert_eq!((current[0].attempts, current[0].budget), (0, 3));
            assert_eq!(current[0].human_decision, None);
            assert_eq!(current[1].classification, "new");
            decide(conn, 8, true, None)?;
            assert!(budgets(conn, 8)?.iter().all(|budget| !budget.available()));
            Ok(())
        })
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn dismissal_follows_the_issue_across_revisions() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db = crate::store::Store::open(dir.path().join("reviews.sqlite"))?;
        db.run(|conn| {
            fixture(conn)?;
            const KEY: &str = "component|invariant|mechanism";
            revision(conn, 1, false)?;
            review(conn, 1, "failed", &[KEY])?;
            let id = budgets(conn, 1)?[0].root_cause_id;
            set_dismissed(conn, id, 1, "Reviewer", true)?;
            revision(conn, 2, false)?;
            review(conn, 2, "failed", &[KEY])?;
            let repeated = &budgets(conn, 2)?[0];
            assert_eq!(repeated.root_cause_id, id);
            assert!(repeated.dismissed && !repeated.available());
            set_dismissed(conn, id, 2, "Reviewer", false)?;
            let restored = &budgets(conn, 2)?[0];
            assert!(!restored.dismissed && restored.available());
            assert_eq!((restored.attempts, restored.budget), (0, 3));
            Ok(())
        })
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn churn_and_ambiguous_identity_pause_retries() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db = crate::store::Store::open(dir.path().join("reviews.sqlite"))?;
        db.run(|conn| {
            fixture(conn)?;
            for id in 1..=4 {
                revision(conn, id, id > 1)?;
                if id > 1 {
                    attempts(
                        conn,
                        id - 1,
                        id,
                        &[budgets(conn, id - 1)?[0].root_cause_id],
                        true,
                    )?;
                }
                review(
                    conn,
                    id,
                    "failed",
                    &[&format!("component|invariant|mechanism-{id}")],
                )?;
                assert_eq!(churn_paused(conn, id)?, id == 4);
            }
            revision(conn, 5, false)?;
            review(conn, 5, "failed", &["component|invariant|mechanism-4"; 2])?;
            let ambiguous = budgets(conn, 5)?;
            assert_eq!(ambiguous.len(), 2);
            assert_ne!(ambiguous[0].root_cause_id, ambiguous[1].root_cause_id);
            assert!(
                ambiguous
                    .iter()
                    .all(|budget| budget.classification == "ambiguous" && !budget.available())
            );
            assert!(!churn_paused(conn, 5)?);
            Ok(())
        })
        .await?;
        Ok(())
    }
}

pub fn set_dismissed(
    conn: &Connection,
    issue: i64,
    revision: i64,
    reviewer: &str,
    dismissed: bool,
) -> Result<(), Error> {
    if dismissed {
        conn.execute("INSERT INTO review_issue_dismissals(issue_id, revision_id, reviewer) VALUES (?1, ?2, ?3)
                      ON CONFLICT(issue_id) DO NOTHING", params![issue, revision, reviewer])?;
    } else {
        conn.execute(
            "DELETE FROM review_issue_dismissals WHERE issue_id = ?1",
            [issue],
        )?;
    }
    Ok(())
}
