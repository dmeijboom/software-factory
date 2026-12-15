use std::{process::Stdio, time::Duration};

use axum::{
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use maud::html;
use rusqlite::{Connection, OptionalExtension};
use tokio::{io::AsyncWriteExt, process::Command};

use crate::store::{Error, Store};

pub(super) async fn ticket(State(db): State<Store>, Path(ticket): Path<String>) -> Response {
    image(db, Some(ticket), None, false).await
}

pub(super) async fn revision(State(db): State<Store>, Path(revision): Path<i64>) -> Response {
    image(db, None, Some(revision), false).await
}

pub(super) async fn download(State(db): State<Store>, Path(revision): Path<i64>) -> Response {
    image(db, None, Some(revision), true).await
}

async fn image(
    db: Store,
    ticket: Option<String>,
    revision: Option<i64>,
    download: bool,
) -> Response {
    let svg = db
        .run(move |conn| {
            let tx = conn.transaction()?;
            let trace = load(&tx, ticket.as_deref(), revision)?;
            Ok(svg(&trace))
        })
        .await;
    let svg = match svg {
        Ok(svg) => svg,
        Err(err) => return super::WebError::from(err).into_response(),
    };
    match tokio::time::timeout(Duration::from_secs(5), rasterize(&svg)).await {
        Ok(Ok(png)) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (
                    header::CONTENT_DISPOSITION,
                    if download {
                        "attachment; filename=\"factory-traceability.png\""
                    } else {
                        "inline; filename=\"factory-traceability.png\""
                    },
                ),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            png,
        )
            .into_response(),
        error => {
            eprintln!("Traceability image rendering failed: {error:?}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not render the traceability image.",
            )
                .into_response()
        }
    }
}

async fn rasterize(svg: &str) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new(option_env!("FACTORY_TRACE_RENDERER").unwrap_or("rsvg-convert"));
    if let Some(config) = option_env!("FACTORY_TRACE_FONTCONFIG") {
        command.env("FONTCONFIG_FILE", config);
    }
    let mut child = command
        .arg("--zoom=2")
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("Missing renderer stdin"))?;
    input.write_all(svg.as_bytes()).await?;
    drop(input);
    let output = child.wait_with_output().await?;
    anyhow::ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

struct Trace {
    ticket: String,
    plan: Option<Entry>,
    revision: Option<Entry>,
    model: Option<String>,
    checks: Vec<CheckResult>,
}

struct Entry {
    label: String,
    state: String,
    reviewer: Option<String>,
    at: String,
}

struct CheckResult {
    name: String,
    status: String,
    submitted: bool,
    total: i64,
}

fn load(conn: &Connection, ticket: Option<&str>, revision: Option<i64>) -> Result<Trace, Error> {
    let ticket = if let Some(revision) = revision {
        let (ticket, publishable): (String, bool) = conn
            .query_row(
                "SELECT c.ticket_id, r.state = 'approved' AND ((r.plan_version_id IS NULL AND r.adoption_json IS NOT NULL AND c.pr_url IS NOT NULL) OR EXISTS (
                SELECT 1 FROM versions v WHERE v.id = r.plan_version_id
                AND v.state = 'approved' AND v.cancelled_at IS NULL AND v.git_commit IS NOT NULL
                AND v.number = (SELECT MAX(number) FROM versions WHERE ticket_id = c.ticket_id)
             )) AND r.number = (SELECT MAX(number) FROM revisions WHERE change_id = c.id)
             FROM revisions r JOIN changes c ON c.id = r.change_id WHERE r.id = ?1",
                [revision],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if !publishable {
            return Err(Error::Conflict(
                "A PR image requires the latest approved adopted revision or the latest approved code revision under the current approved plan.",
            ));
        }
        ticket
    } else {
        ticket.ok_or(Error::NotFound)?.to_owned()
    };
    let display = conn
        .query_row(
            "SELECT COALESCE(NULLIF((SELECT ticket_key FROM versions WHERE ticket_id = t.id
                  ORDER BY number DESC LIMIT 1), ''),
                 (SELECT json_extract(r.adoption_json, '$.kaneo.ticket_key')
                  FROM changes c JOIN revisions r ON r.change_id = c.id WHERE c.ticket_id = t.id
                  ORDER BY r.number DESC LIMIT 1), t.id) FROM tickets t WHERE t.id = ?1",
            [&ticket],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    let plan = conn
        .query_row(
            "SELECT number, CASE WHEN cancelled_at IS NOT NULL THEN 'cancelled' ELSE state END,
                CASE WHEN cancelled_at IS NOT NULL THEN cancelled_by ELSE reviewed_by END,
                COALESCE(cancelled_at, decided_at, submitted_at)
         FROM versions WHERE ticket_id = ?1 ORDER BY number DESC LIMIT 1",
            [&ticket],
            |row| {
                Ok(Entry {
                    label: format!("Plan v{}", row.get::<_, i64>(0)?),
                    state: row.get(1)?,
                    reviewer: row.get(2)?,
                    at: row.get(3)?,
                })
            },
        )
        .optional()?;
    let implementation = conn.query_row(
        "SELECT r.id, r.number, substr(r.head_sha, 1, 8), r.state, r.reviewed_by,
                COALESCE(r.decided_at, r.submitted_at), p.agent_model, r.plan_version_id
         FROM changes c JOIN revisions r ON r.change_id = c.id
             LEFT JOIN run_provenance p ON p.revision_id = r.id AND r.plan_version_id IS NOT NULL
         WHERE c.ticket_id = ?1 AND r.number = (SELECT MAX(number) FROM revisions WHERE change_id = c.id)
             AND r.plan_version_id IS (SELECT id FROM versions WHERE ticket_id = ?1 ORDER BY number DESC LIMIT 1)
             AND NOT EXISTS (SELECT 1 FROM versions WHERE id = r.plan_version_id AND cancelled_at IS NOT NULL)
         LIMIT 1",
        [&ticket], |row| {
            let head: String = row.get(2)?;
            let suffix = if row.get::<_, Option<i64>>(7)?.is_none() { " · adopted PR" } else { "" };
            Ok((row.get::<_, i64>(0)?, Entry {
                label: format!("Revision {} · {head}{suffix}", row.get::<_, i64>(1)?),
                state: row.get(3)?, reviewer: row.get(4)?, at: row.get(5)?,
            }, row.get::<_, Option<String>>(6)?))
        },
    ).optional()?;
    let (revision, model, checks) = if let Some((id, revision, model)) = implementation {
        let checks = conn.prepare(
            "SELECT name, status, kind = 'submitted', COUNT(*) OVER () FROM checks WHERE revision_id = ?1
             ORDER BY CASE status WHEN 'failed' THEN 0 WHEN 'errored' THEN 1 WHEN 'passed' THEN 3 ELSE 2 END, id
             LIMIT 8",
        )?.query_map([id], |row| Ok(CheckResult {
            name: row.get(0)?, status: row.get(1)?, submitted: row.get(2)?, total: row.get(3)?,
        }))?.collect::<rusqlite::Result<_>>()?;
        (Some(revision), model, checks)
    } else {
        (None, None, Vec::new())
    };
    Ok(Trace {
        ticket: display,
        plan,
        revision,
        model,
        checks,
    })
}

fn compact(value: &str, max: usize) -> String {
    let mut chars = value
        .chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '\u{fffe}' | '\u{ffff}'));
    let mut text: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

fn detail(actor: Option<&str>, at: &str) -> String {
    let time = format!("{}Z", at.replace(' ', "T"))
        .parse::<jiff::Timestamp>()
        .ok()
        .and_then(|instant| instant.in_tz("Europe/Amsterdam").ok())
        .map_or_else(
            || format!("{} UTC", compact(at, 19)),
            |local| local.strftime("%d %b %Y, %H:%M:%S %Z").to_string(),
        );
    match actor {
        Some(actor) => format!("{time} · {}", compact(actor, 27)),
        None => time,
    }
}

fn badge(value: &str, x: usize, y: usize, width: usize) -> maud::Markup {
    let (label, ink, tint) = match value {
        "approved" => ("Approved", "#19633f", "#e9f5ed"),
        "passed" => ("Passed", "#19633f", "#e9f5ed"),
        "changes_requested" => ("Changes requested", "#9e3242", "#fbecef"),
        "cancelled" => ("Cancelled", "#9e3242", "#fbecef"),
        "failed" => ("Failed", "#9e3242", "#fbecef"),
        "errored" => ("Errored", "#9e3242", "#fbecef"),
        "running" => ("Running", "#805408", "#fcf3dc"),
        "queued" => ("Queued", "#805408", "#fcf3dc"),
        "pending" => ("Pending", "#805408", "#fcf3dc"),
        "skipped" => ("Skipped", "#526174", "#edf1f6"),
        _ => ("Unknown", "#526174", "#edf1f6"),
    };
    html! {
        rect x=(x) y=(y) width=(width) height="24" rx="12" fill=(tint) {}
        text x=(x + width / 2) y=(y + 17) text-anchor="middle" font-size="14" font-weight="bold" fill=(ink) { (label) }
    }
}

fn svg(trace: &Trace) -> String {
    let hidden = trace
        .checks
        .first()
        .map_or(0, |row| row.total - trace.checks.len() as i64);
    let has_code = trace.revision.is_some();
    let checks_top = 308;
    let height = if has_code {
        checks_top + 66 + trace.checks.len().max(1) * 34 + if hidden > 0 { 24 } else { 0 }
    } else {
        266
    };
    html! {
        svg xmlns="http://www.w3.org/2000/svg" width="660" height=(height) viewBox=(format!("0 0 660 {height}")) font-family="DejaVu Sans, sans-serif" {
            defs {
                clipPath id="card" { rect x="8" y="8" width="644" height=(height - 16) rx="15" {} }
                @if has_code {
                    clipPath id="check-names" { rect x="32" y=(checks_top + 40) width="483" height=(height - checks_top - 40) {} }
                    clipPath id="model-name" { rect x="54" y="266" width="574" height="30" {} }
                }
            }
            g clip-path="url(#card)" {
                rect x="8" y="8" width="644" height=(height - 16) fill="white" {}
                rect x="8" y="8" width="644" height="91" fill="#edf1f6" {}
                rect x="32" y="30" width="46" height="46" rx="11" fill="#202733" {}
                text x="55" y="59" text-anchor="middle" fill="white" font-size="17" font-weight="bold" { "SF" }
                text x="94" y="47" fill="#526174" font-size="14" font-weight="bold" { "Software Factory / Review trace" }
                text x="94" y="76" fill="#202733" font-size="26" font-weight="bold" { (compact(&trace.ticket, 32)) }

                @for (y, title, entry, empty) in [
                    (125, "Plan review", &trace.plan, "No plan on record"),
                    (213, "Code review", &trace.revision, "No revision for the current plan"),
                ] {
                    @if y == 213 { path d="M32 190H628" stroke="#d5dce5" {} }
                    text x="32" y=(y) fill="#526174" font-size="14" font-weight="bold" { (title) }
                    @if let Some(row) = entry {
                        text x="32" y=(y + 25) font-size="19" font-weight="bold" fill="#202733" { (row.label) }
                        (badge(&row.state, 454, y + 6, 174))
                        text x="32" y=(y + 48) font-size="16" fill="#526174" { (detail(row.reviewer.as_deref(), &row.at)) }
                        @if y == 213 {
                            g transform="translate(32 270)" fill="none" stroke="#526174" stroke-width="1.4" stroke-linecap="round" {
                                rect x="3" y="3" width="10" height="10" rx="2" {}
                                rect x="6" y="6" width="4" height="4" rx=".5" {}
                                path d="M6 1v2m4-2v2M6 13v2m4-2v2M1 6h2m-2 4h2m10-4h2m-2 4h2" {}
                            }
                            text x="54" y="284" font-size="16" fill="#526174" clip-path="url(#model-name)" {
                                "Model: " (trace.model.as_deref().map_or_else(|| "Not recorded".to_owned(), |model| compact(model, 48)))
                            }
                        }
                    } @else {
                        text x="32" y=(y + 28) fill="#526174" font-size="16" { (empty) }
                    }
                }
                @if has_code {
                    rect x="8" y=(checks_top) width="644" height=(height - checks_top - 8) fill="#f5f7fa" {}
                    path d=(format!("M8 {checks_top}H652")) stroke="#d5dce5" {}
                    text x="32" y=(checks_top + 29) fill="#202733" font-size="18" font-weight="bold" { "Code checks" }
                    @if trace.checks.is_empty() {
                        text x="32" y=(checks_top + 59) fill="#526174" font-size="16" { "No checks recorded" }
                    }
                    @for (i, check) in trace.checks.iter().enumerate() {
                        @let y = checks_top + 40 + i * 34;
                        @let name = if check.submitted { &check.name } else {
                            crate::agent_config::builtin_title(&check.name).unwrap_or(&check.name)
                        };
                        @if i != 0 { path d=(format!("M32 {}H628", y - 5)) stroke="#d5dce5" {} }
                        text x="32" y=(y + 18) fill="#202733" font-size="16" clip-path="url(#check-names)" {
                            (compact(name, if check.submitted { 32 } else { 44 }))
                            @if check.submitted { " (self-reported)" }
                        }
                        (badge(&check.status, 532, y, 96))
                    }
                    @if hidden > 0 {
                        text x="32" y=(checks_top + 58 + trace.checks.len() * 34) fill="#526174" font-size="16" { "+" (hidden) " more checks" }
                    }
                }
            }
            rect x="8" y="8" width="644" height=(height - 16) rx="15" fill="none" stroke="#d5dce5" {}
        }
    }.into_string()
}

#[tokio::test]
async fn trace_uses_only_current_revision_provenance_and_checks() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    Store::open(dir.path().join("reviews.db"))?.run(|conn| {
        conn.execute_batch("INSERT INTO tickets (id, repo, root) VALUES ('ticket','repo','/tmp');
            INSERT INTO versions (id,ticket_id,number,plan,ticket_key,idempotency_key) VALUES
                (1,'ticket',1,'private','ENG-42','p1'), (2,'ticket',2,'private','ENG-42','p2');
            UPDATE versions SET state='approved',reviewed_by='A & <B>',decided_at='2026-03-29 00:59:00',git_commit='base';
            INSERT INTO changes (id,ticket_id) VALUES (1,'ticket');
            INSERT INTO revisions (id,change_id,number,plan_version_id,idempotency_key,target_branch,target_sha,base_sha,head_sha) VALUES
                (1,1,1,1,'r1','main','t','b','old-sha'), (2,1,2,2,'r2','main','t','b','abcdef12');
            UPDATE revisions SET state='approved',reviewed_by='Code reviewer',decided_at='2026-03-29 01:00:00';
            INSERT INTO run_provenance (revision_id,agent_model) VALUES (1,'old-model'), (2,'provider/implementation');
            INSERT INTO checks (revision_id,name,status,kind,details) VALUES
                (1,'old-check','passed','submitted','internal'), (2,'cargo test','passed','submitted','private-log');
            INSERT INTO checks (revision_id,name,status,kind,profile_json,git_dir,adr_paths_json) VALUES
                (2,'builtin:plan-alignment','passed','agent','{}','/private','[]'),
                (2,'builtin:helm','queued','agent','{}','/private','[]');")?;
        let rendered = svg(&load(conn, None, Some(2))?);
        for expected in ["ENG-42", "Plan v2", "A &amp; &lt;B&gt;", "Revision 2 · abcdef12", "Code reviewer",
            "29 Mar 2026, 01:59:00 CET", "29 Mar 2026, 03:00:00 CEST", "Model: provider/implementation",
            "cargo test (self-reported)", "Plan alignment", "Helm review", "Passed", "Queued"] {
            assert!(rendered.contains(expected), "Missing {expected}");
        }
        for hidden in ["Plan v1", "old-sha", "old-model", "old-check", "private-log", "builtin:"] {
            assert!(!rendered.contains(hidden), "Unexpected {hidden}");
        }
        conn.execute("INSERT INTO versions (ticket_id,number,plan,idempotency_key) VALUES ('ticket',3,'new scope','p3')", [])?;
        let trace = load(conn, Some("ticket"), None)?;
        assert!(trace.revision.is_none() && trace.model.is_none() && trace.checks.is_empty());
        assert!(svg(&trace).contains("No revision for the current plan"));
        Ok(())
    }).await?;
    Ok(())
}
