use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{
    revisions,
    store::{self, Error},
};

#[derive(Serialize)]
pub struct Issue {
    pub check_id: i64,
    pub index: i64,
    pub title: String,
    pub path: Option<String>,
    pub last_seen: i64,
    pub outcome: Option<String>,
    pub note: Option<String>,
    pub follow_up_url: Option<String>,
    pub reviewer: Option<String>,
}

pub fn list(conn: &Connection, revision: i64) -> Result<Vec<Issue>, Error> {
    Ok(conn.prepare(
        "WITH history AS (
            SELECT c.id, CAST(f.key AS INTEGER) AS idx, r.number,
                   f.value ->> '$.title' AS title, f.value ->> '$.path' AS path,
                   COALESCE(f.value ->> '$.disposition', 'needs_action') AS disposition,
                   f.value ->> '$.duplicate_of.title' AS kept_title,
                   f.value ->> '$.duplicate_of.path' AS kept_path
            FROM revisions current JOIN revisions r ON r.change_id = current.change_id
              AND r.number <= current.number
            JOIN checks c ON c.revision_id = r.id, json_each(c.findings_json) f
            WHERE current.id = ?1
        ), latest AS (
            SELECT *, ROW_NUMBER() OVER (PARTITION BY lower(trim(title)), path ORDER BY number DESC,
                CASE disposition WHEN 'duplicate' THEN 0 WHEN 'needs_action' THEN 1 ELSE 2 END, id) AS last
            FROM history
        ), seen AS (
            SELECT h.id, h.idx, h.number,
                COALESCE(l.kept_title, h.title) AS title,
                CASE WHEN l.kept_title IS NULL THEN h.path ELSE l.kept_path END AS path
            FROM history h JOIN latest l ON l.last = 1 AND lower(trim(l.title)) = lower(trim(h.title)) AND l.path IS h.path
            WHERE h.disposition = 'needs_action'
        ), grouped AS (
            SELECT *, ROW_NUMBER() OVER issue AS first, MAX(number) OVER (
                PARTITION BY lower(trim(title)), path) AS last_seen
            FROM seen WINDOW issue AS (PARTITION BY lower(trim(title)), path ORDER BY number, id, idx)
        )
        SELECT g.id, g.idx, g.title, g.path, g.last_seen, o.outcome, o.note, o.follow_up_url, o.reviewer
        FROM grouped g LEFT JOIN finding_outcomes o
          ON o.revision_id = ?1 AND o.check_id = g.id AND o.finding_index = g.idx
        WHERE g.first = 1 ORDER BY g.last_seen DESC, g.id, g.idx"
    )?.query_map([revision], |row| Ok(Issue {
        check_id: row.get(0)?, index: row.get(1)?, title: row.get(2)?, path: row.get(3)?,
        last_seen: row.get(4)?, outcome: row.get(5)?, note: row.get(6)?,
        follow_up_url: row.get(7)?, reviewer: row.get(8)?,
    }))?.collect::<rusqlite::Result<_>>()?)
}

#[derive(Deserialize)]
pub struct Resolution {
    pub check_id: i64,
    pub index: i64,
    pub outcome: String,
    pub note: String,
    #[serde(default)]
    pub follow_up_url: String,
}

pub fn save(
    conn: &mut Connection,
    id: i64,
    resolution: Resolution,
    reviewer: &str,
) -> Result<(), Error> {
    let reviewer = store::validate_actor(reviewer)?;
    let note = resolution.note.trim();
    let link = resolution.follow_up_url.trim();
    let link = (!link.is_empty()).then_some(link);
    if note.is_empty() || note.len() > 4096 {
        return Err(Error::Invalid(
            "Record verification evidence or a rationale (1–4096 bytes).",
        ));
    }
    match (resolution.outcome.as_str(), link) {
        ("verified" | "accepted", None) => (),
        ("deferred", Some(url))
            if url.starts_with("https://")
                && url.len() > 8
                && url.len() <= 512
                && !url.chars().any(|c| c.is_whitespace() || c.is_control()) =>
        {
            ()
        }
        _ => {
            return Err(Error::Invalid(
                "Choose an outcome. Deferred findings require an HTTPS follow-up URL.",
            ));
        }
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let revision = revisions::get(&tx, id)?;
    if !revision.can_decide(id) || crate::workflow::checking(&revision.checks) {
        return Err(Error::Conflict(
            "Findings can only be resolved on the latest pending revision after its checks finish.",
        ));
    }
    if !list(&tx, id)?
        .iter()
        .any(|issue| (issue.check_id, issue.index) == (resolution.check_id, resolution.index))
    {
        return Err(Error::Conflict(
            "That finding does not belong to this review.",
        ));
    }
    tx.execute("INSERT INTO finding_outcomes VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        ON CONFLICT (revision_id, check_id, finding_index) DO UPDATE SET
        outcome = excluded.outcome, note = excluded.note, follow_up_url = excluded.follow_up_url, reviewer = excluded.reviewer",
        params![id, resolution.check_id, resolution.index, resolution.outcome, note, link, reviewer])?;
    tx.commit()?;
    Ok(())
}
