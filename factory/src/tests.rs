use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use tower::ServiceExt;

use crate::{
    checks::{self, Check, Kind, Status},
    store::{
        self, Attribution, ClientIdentity, Decision, Error, GitIdentity, Kaneo, Store, Submission,
        Workspace,
    },
    web,
};

fn submission(key: &str, previous: Option<i64>, plan: &str) -> Submission {
    Submission {
        automatic_rework: false,
        ticket_id: "ticket-1".into(),
        workspace: Workspace {
            repo: "git@github.com:example/agents.git".into(),
            root: "/work/agents".into(),
            commit: Some("56f741d36a97bb614ac483a171df5202b3cfa3ec".into()),
            branch: Some("work/plan-review".into()),
        },
        kaneo: Kaneo {
            ticket_key: Some("ENG-42".into()),
            title: Some("Ship the review directory".into()),
            url: Some("https://kaneo.example/eng/42".into()),
            board_id: Some("board-eng".into()),
            board_name: Some("Engineering".into()),
        },
        harness: None,
        agent_model: "test/model".into(),
        agent_session_id: Some("test-session".into()),
        agent_reasoning: Some("high".into()),
        plan: plan.into(),
        attachments: None,
        expected_version: previous,
        idempotency_key: key.into(),
    }
}

fn submit(conn: &mut rusqlite::Connection, input: Submission) -> Result<store::Version, Error> {
    submit_plan(conn, input, None)
}

fn submit_plan(
    conn: &mut rusqlite::Connection,
    input: Submission,
    config: Option<&crate::agent_config::Config>,
) -> Result<store::Version, Error> {
    store::submit(
        conn,
        input,
        Attribution {
            requester: GitIdentity {
                name: "Plan Requester".into(),
                email: "requester@example.test".into(),
            },
            agent_name: "Pi".into(),
            agent_version: "1.6.0".into(),
            mcp_client: ClientIdentity {
                name: "plan-review-stdio".into(),
                version: "1.0".into(),
            },
        },
        config,
        &Default::default(),
    )
}

#[tokio::test]
async fn persistence_retries_and_stale_writes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plans.db");
    let db = Store::open(path.clone())?;
    let (first, second) = db
        .run(|conn| {
            let mut missing_model = submission("missing-model", None, "Initial plan");
            missing_model.agent_model = " ".into();
            assert!(matches!(
                submit(conn, missing_model),
                Err(Error::Invalid(_))
            ));
            let mut session_path = submission("session-path", None, "Initial plan");
            session_path.agent_session_id = Some("/home/user/session.jsonl".into());
            assert!(matches!(submit(conn, session_path), Err(Error::Invalid(_))));
            let v1 = submit(conn, submission("first", None, "Initial plan"))?;
            store::decide(
                conn,
                v1.version,
                Decision::Approved { feedback: None },
                "First Reviewer",
            )?;
            let mut revision = submission("second", Some(v1.version), "Revised plan");
            revision.workspace.commit = Some("eccb6f3a681d0f9f09a90e9422d0b77c4122c028".into());
            let v2 = submit(conn, revision)?;
            assert_ne!(v1.workspace.commit, v2.workspace.commit);
            let mut wrong_base = submission("second", Some(v1.version), "Revised plan");
            wrong_base.workspace.branch = Some("different-branch".into());
            assert!(matches!(submit(conn, wrong_base), Err(Error::Conflict(_))));
            assert_eq!(v2.decision, Decision::Pending);
            assert_eq!(v2.number, 2);

            let retry = submit(conn, submission("first", None, "Initial plan"))?;
            assert_eq!(
                (retry.version, retry.current_version),
                (v1.version, v2.version)
            );
            assert!(matches!(
                submit(conn, submission("first", None, "Different payload")),
                Err(Error::Conflict(_))
            ));
            assert!(matches!(
                submit(conn, submission("stale", Some(v1.version), "Stale plan")),
                Err(Error::Conflict(_))
            ));
            let mut wrong_workspace = submission("wrong", Some(v2.version), "Wrong workspace");
            wrong_workspace.workspace.root = "/another/workspace".into();
            assert!(matches!(
                submit(conn, wrong_workspace),
                Err(Error::Conflict(_))
            ));
            Ok((v1.version, v2.version))
        })
        .await?;
    drop(db);
    Store::open(path)?
        .run(move |conn| {
            let first = store::get(conn, first)?;
            assert_eq!(first.decision, Decision::Approved { feedback: None });
            assert_eq!(first.reviewed_by.as_deref(), Some("First Reviewer"));
            let current = store::latest(conn, "ticket-1")?;
            assert_eq!(
                (current.version, current.decision),
                (second, Decision::Pending)
            );
            Ok(())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn review_flow_and_browser_write_boundary() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("plans.db"))?;
    let host = "dev-01.brain.hive:8401";
    let app = web::router(
        db.clone(),
        vec![host.into()],
        Some("Configured Git Name".into()),
    );
    let first = db
        .run(|conn| {
            submit(
                conn,
                submission(
                    "first",
                    None,
                    "<script>test</script>\n\n```mermaid\nflowchart TD\nA --> B\n```",
                ),
            )
        })
        .await?;
    let root = format!("/reviews/{}", first.version);
    let req = |method: &str, path: &str, host: &str, origin: Option<&str>, body: &'static str| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("host", host)
            .header("content-type", "application/x-www-form-urlencoded");
        if let Some(origin) = origin {
            req = req.header("origin", origin);
        }
        req.body(Body::from(body))
    };
    let origin = Some("http://dev-01.brain.hive:8401");
    db.run(|conn| {
        let mut other = submission("other", None, "Another plan");
        other.ticket_id = "ticket-2".into();
        other.workspace.repo = "example/other".into();
        other.kaneo.title = Some("Other ticket".into());
        other.kaneo.board_id = Some("board-ops".into());
        other.kaneo.board_name = Some("Operations".into());
        submit(conn, other)
    })
    .await?;
    for (query, expected, excluded) in [
        ("", "Other ticket", "No plans"),
        (
            "?q=ship&repo=example%2Fagents&board=board-eng&state=pending",
            "Ship the review directory",
            "Other ticket",
        ),
        (
            "?state=approved",
            "No reviews match",
            "Ship the review directory",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(req(
                "GET",
                &format!("/command-room/list{query}"),
                host,
                None,
                "",
            )?)
            .await?;
        let body = to_bytes(response.into_body(), 262_144).await?;
        let body = std::str::from_utf8(&body)?;
        assert!(body.contains(expected), "{query}: {expected}");
        assert!(!body.contains(excluded), "{query}: {excluded}");
    }
    let response = app
        .clone()
        .oneshot(req("GET", &root, host, None, "")?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 262_144).await?;
    let body = std::str::from_utf8(&body)?;
    assert!(body.contains("· Software Factory</title>"));
    assert!(body.contains(
        "<article class=\"plan-document\" aria-label=\"Implementation plan\"><div class=\"plan-markdown\">"
    ));
    assert!(!body.contains("Show full plan"));
    assert!(body.contains(">Plan review</span>"));
    assert!(body.contains("&lt;script&gt;test&lt;/script&gt;"));
    assert!(body.contains("/assets/mermaid.js"));
    assert!(body.contains(&format!("href=\"{root}\" aria-current=\"page\">Overview")));
    assert!(body.contains(&format!("href=\"{root}?tab=versions\">History")));
    assert!(
        matches!((body.find("?tab=versions"), body.find("?tab=changes")),
        (Some(checks), Some(changes)) if checks < changes)
    );
    assert!(!body.contains("Check results"));
    assert!(body.contains("Approve version 1"));
    assert!(body.contains("https://github.com/example/agents"));
    assert!(body.contains("aria-label=\"Run provenance\""));
    assert!(body.contains("<dt>Requester</dt><dd><strong>Plan Requester</strong>"));
    assert!(body.contains("requester@example.test"));
    assert!(body.contains("<dt>Harness</dt>"));
    assert!(body.contains("data-harness=\"pi\""));
    assert!(body.contains("<span class=\"run-version\">1.6.0</span>"));
    assert!(body.contains("<dt>MCP client</dt><dd>plan-review-stdio 1.0</dd>"));
    assert!(body.contains("<dt>Model</dt><dd><code>test/model</code></dd>"));
    assert!(body.contains("<dt>Reasoning</dt><dd>high</dd>"));
    assert!(body.contains("<dt>Session</dt><dd><code>test-session</code></dd>"));
    assert!(!body.contains("name=\"reviewer\""));
    assert!(!body.contains("Your Git name"));
    let (decision_form, _) = body
        .split_once("</form>")
        .ok_or_else(|| anyhow::anyhow!("Missing decision form"))?;
    assert!(decision_form.contains(&format!("action=\"{root}/changes\"")));
    assert!(decision_form.contains(&format!("formaction=\"{root}/approve\"")));
    assert!(matches!(
        (decision_form.find("Request changes"), decision_form.find("Approve version 1")),
        (Some(changes), Some(approve)) if changes < approve
    ));
    assert!(decision_form.contains("Confirm cancellation"));
    assert!(decision_form.contains("data-variant=\"destructive\""));
    assert!(!body.contains("name=\"requester\""));
    assert!(body.contains("work/plan-review"));
    let checks_url = format!("{root}?tab=checks");
    let response = app
        .clone()
        .oneshot(req("GET", &checks_url, host, None, "")?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 262_144).await?;
    let body = std::str::from_utf8(&body)?;
    assert!(body.contains(&format!("href=\"{root}\" aria-current=\"page\">Overview")));
    assert!(!body.contains("No checks for this review."));
    assert!(body.contains("plan-markdown"));
    assert!(body.contains("56f741d3"));
    assert!(!body.contains("/work/agents"));
    assert!(!body.contains("git@github.com:"));

    let approve = format!("{root}/approve");
    let changes = format!("{root}/changes");
    for (request_host, source) in [
        ("127.0.0.1:8401", origin),
        (host, Some("https://not-local.test")),
        (host, None),
    ] {
        let response = app
            .clone()
            .oneshot(req("POST", &approve, request_host, source, "")?)
            .await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let missing_reviewer = web::router(db.clone(), vec![host.into()], None)
        .oneshot(req("POST", &approve, host, origin, "reviewer=Forged")?)
        .await?;
    assert_eq!(missing_reviewer.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let blank = app
        .clone()
        .oneshot(req(
            "POST",
            &changes,
            host,
            origin,
            "reviewer=Reviewer&feedback=++",
        )?)
        .await?;
    assert_eq!(blank.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let response = app
        .clone()
        .oneshot(req(
            "POST",
            &changes,
            host,
            origin,
            "reviewer=Reviewer&feedback=Add+tests",
        )?)
        .await?;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let second = db
        .run(move |conn| {
            let v1 = store::latest(conn, "ticket-1")?;
            assert_eq!(
                v1.decision,
                Decision::ChangesRequested {
                    feedback: "Add tests".into()
                }
            );
            assert_eq!(v1.reviewed_by.as_deref(), Some("Configured Git Name"));
            submit(
                conn,
                submission("second", Some(v1.version), "Add unit tests"),
            )
        })
        .await?;
    let stale = app
        .clone()
        .oneshot(req("POST", &approve, host, origin, "reviewer=Reviewer")?)
        .await?;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let old_page = app
        .clone()
        .oneshot(req("GET", &root, host, None, "")?)
        .await?;
    let body = to_bytes(old_page.into_body(), 262_144).await?;
    let body = std::str::from_utf8(&body)?;
    assert!(!body.contains("Approve version 1"));
    assert!(body.contains("<aside class=\"review-notice\" aria-label=\"This version is read-only\"><div><h2>This version is read-only</h2>"));
    assert!(body.contains(&format!(
        "<form method=\"get\" action=\"/reviews/{}\"><button class=\"btn\" type=\"submit\" data-variant=\"outline\" data-size=\"sm\">Open current version</button>",
        second.version
    )));
    assert!(body.contains("<h2>Review decision</h2><p>Changes requested by Configured Git Name"));
    assert!(matches!(
        (body.find("plan-markdown"), body.find("Add tests")),
        (Some(plan), Some(feedback)) if plan < feedback
    ));
    let current_page = app
        .clone()
        .oneshot(req(
            "GET",
            &format!("/reviews/{}?tab=versions", second.version),
            host,
            None,
            "",
        )?)
        .await?;
    let body = to_bytes(current_page.into_body(), 262_144).await?;
    let body = std::str::from_utf8(&body)?;
    assert!(body.contains("Version history"));
    assert!(body.contains(&format!("href=\"{root}\">Version 1</a>")));
    assert!(body.contains("aria-current=\"page\">Version 2"));
    assert!(!body.contains("Other ticket"));
    let approve_v2 = format!("/reviews/{}/approve", second.version);
    let response = app
        .clone()
        .oneshot(req(
            "POST",
            &approve_v2,
            host,
            origin,
            "reviewer=Another+Reviewer&feedback=++Scope+looks+good++",
        )?)
        .await?;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let latest = db.run(|conn| store::latest(conn, "ticket-1")).await?;
    assert_eq!(latest.reviewed_by.as_deref(), Some("Configured Git Name"));
    assert_eq!(
        (latest.version, latest.decision),
        (second.version, Decision::approve("Scope looks good")?)
    );
    let approved_page = app
        .clone()
        .oneshot(req(
            "GET",
            &format!("/reviews/{}", second.version),
            host,
            None,
            "",
        )?)
        .await?;
    let body = to_bytes(approved_page.into_body(), 262_144).await?;
    assert!(std::str::from_utf8(&body)?.contains("Scope looks good"));
    let cancel_v2 = format!("/reviews/{}/cancel", second.version);
    for (url, source, expected) in [
        (cancel_v2.as_str(), None, StatusCode::FORBIDDEN),
        ("/reviews/1/cancel", origin, StatusCode::CONFLICT),
        (cancel_v2.as_str(), origin, StatusCode::SEE_OTHER),
        (cancel_v2.as_str(), origin, StatusCode::CONFLICT),
    ] {
        let response = app
            .clone()
            .oneshot(req(
                "POST",
                url,
                host,
                source,
                "reviewer=Review+Owner&reason=No+longer+needed",
            )?)
            .await?;
        assert_eq!(response.status(), expected);
    }
    let body = app
        .clone()
        .oneshot(req(
            "GET",
            &format!("/reviews/{}", second.version),
            host,
            None,
            "",
        )?)
        .await?
        .into_body();
    let body = to_bytes(body, 262_144).await?;
    let body = std::str::from_utf8(&body)?;
    assert!(body.contains("Plan cancelled"));
    assert!(body.contains("Previously approved"));
    assert!(body.contains("No longer needed"));
    assert!(!body.contains("Review Owner"));
    assert!(!body.contains("Confirm cancellation"));
    let body = app
        .oneshot(req("GET", "/?state=cancelled", host, None, "")?)
        .await?
        .into_body();
    let body = to_bytes(body, 262_144).await?;
    assert!(std::str::from_utf8(&body)?.contains("Ship the review directory"));
    db.run(move |conn| {
        let latest = store::latest(conn, "ticket-1")?;
        assert_eq!(
            latest.previous_decision,
            Some(Decision::approve("Scope looks good")?)
        );
        assert!(matches!(latest.decision, Decision::Cancelled { .. }));
        assert!(matches!(
            submit(conn, submission("third", Some(second.version), "New plan")),
            Err(Error::Conflict(_))
        ));
        let retry = submit(
            conn,
            submission("second", Some(first.version), "Add unit tests"),
        )?;
        assert!(matches!(retry.decision, Decision::Cancelled { .. }));
        Ok(())
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn migrates_existing_plan_database() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("legacy.db");
    {
        let conn = rusqlite::Connection::open(&path)?;
        conn.execute_batch(include_str!("migrations/schema.sql"))?;
        conn.execute_batch(
            "INSERT INTO tickets VALUES ('legacy', 'example/legacy', '/legacy', 'change');
            INSERT INTO versions (ticket_id, number, plan, idempotency_key, state, decided_at)
            VALUES ('legacy', 1, 'Original plan', 'original', 'approved', CURRENT_TIMESTAMP);",
        )?;
    }
    {
        let conn = rusqlite::Connection::open(&path)?;
        conn.execute_batch(include_str!("migrations/metadata.sql"))?;
        conn.execute("UPDATE versions SET submitted_by = 'Old Submitter'", [])?;
    }
    Store::open(path.clone())?
        .run(|conn| {
            let version = store::latest(conn, "legacy")?;
            assert_eq!(version.plan, "Original plan");
            assert_eq!(version.decision, Decision::Approved { feedback: None });
            assert_eq!(version.kaneo, Kaneo::default());
            assert!(version.reviewed_by.is_none());
            assert!(version.requester.is_none());
            assert!(version.agent.is_none());
            assert!(version.previous_decision.is_none());
            assert!(version.workspace.commit.is_none());
            let mut revision = submission("git-revision", Some(version.version), "Git plan");
            revision.ticket_id = "legacy".into();
            revision.workspace.repo = "example/legacy".into();
            revision.workspace.root = "/legacy".into();
            let updated = submit(conn, revision)?;
            assert!(updated.workspace.commit.is_some());
            assert_eq!(updated.decision, Decision::Pending);
            assert_eq!(store::directory(conn)?.len(), 1);
            Ok(())
        })
        .await?;
    let app = web::router(Store::open(path)?, vec!["localhost:8401".into()], None);
    let response = app
        .oneshot(
            Request::builder()
                .uri("/reviews/1")
                .header("host", "localhost:8401")
                .body(Body::empty())?,
        )
        .await?;
    let body = to_bytes(response.into_body(), 262_144).await?;
    let body = std::str::from_utf8(&body)?;
    assert!(body.contains("<dt>Submitted by</dt><dd>Old Submitter</dd>"));
    assert!(!body.contains("Unknown agent"));
    assert!(!body.contains("(legacy)"));
    Ok(())
}

#[test]
fn renders_finding_paragraphs_without_active_content() {
    let rendered = crate::markdown::render_note(
        "A restore can discard writes.\n\n**Fix:** Keep writes frozen.\n\n- Verify the result in `v4`.\n- [Example](https://example.test) ![diagram](https://example.test/a.png)\n\n<script>alert(1)</script>",
    ).0;
    for expected in [
        "<p>A restore can discard writes.</p>",
        "<p><strong>Fix:</strong>",
        "<ul>",
        "<code>v4</code>",
        "Example diagram",
        "&lt;script&gt;",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected}: {rendered}"
        );
    }
    for forbidden in ["<a ", "<img", "<script>", "example.test"] {
        assert!(
            !rendered.contains(forbidden),
            "unexpected {forbidden}: {rendered}"
        );
    }
}

#[test]
fn renders_markdown_and_detects_diagrams_without_enabling_raw_html() {
    let source = "## Checks\n\n- [x] Compile **first**\n\n| Task | Result |\n| --- | --- |\n| Build | OK |\n\n<script>alert(1)</script>\n\n[Unsafe](javascript:alert%281%29) and [docs](https://example.com).\n\n```mermaid\nflowchart TD\nA --> B\n```";
    let (page, diagrams) = crate::markdown::render(source);
    let page = page.into_string();
    assert!(diagrams);
    for expected in [
        "<h2>Checks</h2>",
        "type=\"checkbox\"",
        "<strong>first</strong>",
        "<div class=\"markdown-table\" role=\"region\" aria-label=\"Markdown table\" tabindex=\"0\"><table>",
        "<th>Task</th><th>Result</th>",
        "<td>Build</td><td>OK</td>",
        "</table>\n</div>",
        "&lt;script&gt;",
        "href=\"#\"",
        "href=\"https://example.com\"",
        "class=\"language-mermaid\"",
    ] {
        assert!(page.contains(expected), "{expected} missing from {page}");
    }
    assert!(!page.contains("<script>"));
    assert!(!crate::markdown::render("Plain text").1);
}

#[test]
fn renders_balanced_plan_disclosures_without_enabling_raw_html() {
    let source = r#"## TL;DR

<details>
<summary>Keep email unchanged <img src=x onerror=alert(1)></summary>

**Why:** Existing behavior.

<script>alert(1)</script>

</details>

<details open onclick="alert(1)">
<summary>Invalid</summary>

Body.

</details>

<details>
<summary>Unclosed</summary>

Still visible.
"#;
    let (page, _) = crate::markdown::render(source);
    let page = page.into_string();
    assert_eq!(
        page.matches("<details class=\"markdown-disclosure\">")
            .count(),
        1
    );
    assert!(
        page.contains("<summary>Keep email unchanged &lt;img src=x onerror=alert(1)&gt;</summary>")
    );
    assert!(page.contains("<p><strong>Why:</strong> Existing behavior.</p>"));
    assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert_eq!(page.matches("</details>").count(), 1);
    assert!(page.contains("&lt;details open onclick="));
    assert!(page.contains("&lt;summary&gt;Unclosed&lt;/summary&gt;"));
}

#[test]
fn renders_plan_callouts_and_escapes_code_captions() {
    let source =
        "> [!WARNING]\n> Read **first**.\n\n```<img>\n<em>literal</em>\n```\n\n```\nplain\n```";
    let (page, diagrams) = crate::markdown::render(source);
    let page = page.into_string();
    assert!(!diagrams);
    assert!(page.contains("<blockquote class=\"markdown-alert-warning\">"));
    assert!(page.contains("<p class=\"markdown-callout-label\">Warning</p>"));
    assert!(page.contains("<p>Read <strong>first</strong>.</p>"));
    assert!(page.contains("<figcaption>&lt;img&gt;</figcaption>"));
    assert!(page.contains("&lt;em&gt;literal&lt;/em&gt;"));
    assert!(page.contains("<pre><code>plain\n</code></pre>"));
    assert_eq!(page.matches("<figure").count(), 1);
    assert!(!page.contains("<img>"));
}

#[test]
fn repository_labels_and_github_links() {
    for (input, name, github) in [
        (
            "https://github.com/owner/example.git",
            "owner/example",
            true,
        ),
        ("git@github.com:owner/example.git", "owner/example", true),
        (
            "ssh://git@github.com/owner/example.git/",
            "owner/example",
            true,
        ),
        (
            "https://github.com.evil.test/owner/example.git",
            "owner/example",
            false,
        ),
        (
            "https://github.com@evil.test/owner/example.git",
            "owner/example",
            false,
        ),
        (
            "/home/user/github.com/owner/example",
            "owner/example",
            false,
        ),
        ("/home/user/work/example", "example", false),
    ] {
        let repo = crate::git::repository(input);
        assert_eq!(repo.name, name, "{input}");
        let expected = github.then(|| format!("https://github.com/{name}"));
        assert_eq!(repo.github_url, expected, "{input}");
        let should_show_icon = github || input.starts_with("/home/user/github.com/");
        let markup = crate::web::repository_link(&repo).into_string();
        assert_eq!(
            markup.contains("repository-icon"),
            should_show_icon,
            "{input}"
        );
        assert_eq!(markup.contains("href="), github, "{input}");
    }
}

#[test]
fn recognizes_harnesses_without_using_the_model_provider() {
    for (client, name, kind) in [
        ("pi", "pi.dev", "pi"),
        ("pi.dev", "pi.dev", "pi"),
        ("claude-code", "Claude Code", "claude-code"),
        ("codex-mcp-client", "Codex CLI", "codex"),
        ("Other Harness", "Other Harness", "generic"),
    ] {
        let harness = crate::harness::Harness::from_client(client);
        assert_eq!(harness.name, name);
        let icon = harness.icon().into_string();
        assert!(icon.contains(&format!("data-harness=\"{kind}\"")));
        assert!(icon.contains("<svg"));
    }
}

#[test]
fn requires_harness_identity_when_peer_is_a_bridge() {
    let bridge = ClientIdentity {
        name: "plan-review-stdio".into(),
        version: "1.0".into(),
    };
    let pi = ClientIdentity {
        name: "pi.dev".into(),
        version: "1.6.0".into(),
    };
    assert!(matches!(
        crate::harness::resolve(None, &bridge),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        crate::harness::resolve(Some(&bridge), &bridge),
        Err(Error::Invalid(_))
    ));
    assert_eq!(crate::harness::resolve(Some(&pi), &bridge).ok(), Some(&pi));
    assert_eq!(crate::harness::resolve(None, &pi).ok(), Some(&pi));
}

#[tokio::test]
async fn plan_changes_compares_each_version_to_its_predecessor() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("plans.db"))?;
    let ids = db
        .run(|conn| {
            let first = submit(conn, submission("first", None, "Keep this\nRemove this\n"))?;
            let second = submit(
                conn,
                submission(
                    "second",
                    Some(first.version),
                    "Keep this\n<script>added</script>\n",
                ),
            )?;
            let third = submit(
                conn,
                submission(
                    "third",
                    Some(second.version),
                    "Keep this\n<script>added</script>\n",
                ),
            )?;
            Ok([first.version, second.version, third.version])
        })
        .await?;
    let host = "localhost:8401";
    let app = web::router(db, vec![host.into()], None);
    for (id, expected) in [
        (ids[0], "There is no previous plan to compare."),
        (ids[1], "+&lt;script&gt;added&lt;/script&gt;"),
        (ids[2], "No changes to the plan text."),
    ] {
        let path = format!("/reviews/{id}?tab=changes");
        let response = app
            .clone()
            .oneshot(
                Request::get(&path)
                    .header("host", host)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 262_144).await?;
        let body = std::str::from_utf8(&body)?;
        assert!(body.contains(&format!("href=\"{path}\" aria-current=\"page\">Changes")));
        assert!(body.contains(expected), "{path}: {expected}");
        assert!(!body.contains("<script>added</script>"));
        assert!(!body.contains("plan-markdown"));
        assert!(!body.contains("Plan changes"));
        if id == ids[1] {
            assert!(
                body.contains("</nav><div class=\"diff-body\"><details class=\"diff-file\" open>")
            );
            assert!(body.contains("class=\"diff-file-name\">plan.md</span>"));
            assert!(body.contains("aria-label=\"Diff for plan.md\""));
            assert!(!body.contains("Download patch"));
            assert!(body.contains("-Remove this"));
            assert!(body.contains("data-tone=\"addition\""));
            assert!(body.contains("data-tone=\"deletion\""));
        }
    }
    Ok(())
}

#[tokio::test]
async fn review_wait_observes_browser_decisions_and_rejects_stale_versions() -> anyhow::Result<()> {
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plans.db");
    let db = Store::open(path.clone())?;
    let web_db = Store::open(path)?;
    let host = "localhost:8401";
    let app = web::router(web_db.clone(), vec![host.into()], Some("Reviewer".into()));
    let first = db
        .run(|conn| submit(conn, submission("first", None, "Initial plan")))
        .await?;
    let poll = |version, duration| db.wait_for_review("ticket-1".into(), version, None, duration);
    let short = Duration::from_millis(20);
    assert!(matches!(
        poll(first.version, short).await?,
        store::ReviewUpdate::Pending
    ));

    let wait = poll(first.version, Duration::from_secs(3));
    tokio::pin!(wait);
    assert!(tokio::time::timeout(short, &mut wait).await.is_err());
    let response = app
        .oneshot(
            Request::post(format!("/reviews/{}/changes", first.version))
                .header("host", host)
                .header("origin", format!("http://{host}"))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("reviewer=Reviewer&feedback=Add+tests"))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(matches!(wait.await?, store::ReviewUpdate::Decided));
    let request = serde_json::json!({"kind":"plan", "ticket_id":"ticket-1", "version":first.version, "check_cursor":""});
    let (status, body) = review_watch(&db, request.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body)?["status"],
        "decided"
    );

    let second = web_db
        .run(move |conn| {
            let version = submit(conn, submission("second", Some(first.version), "Add tests"))?;
            store::decide(
                conn,
                version.version,
                Decision::Approved { feedback: None },
                "Reviewer",
            )?;
            Ok(version.version)
        })
        .await?;
    assert!(matches!(
        poll(first.version, short).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        poll(second, short).await?,
        store::ReviewUpdate::Decided
    ));
    assert_eq!(review_watch(&db, request).await?.0, StatusCode::CONFLICT);
    web_db
        .run(move |conn| store::cancel(conn, second, "Reviewer", "No longer needed"))
        .await?;
    assert!(matches!(
        poll(second, short).await?,
        store::ReviewUpdate::Decided
    ));
    Ok(())
}

#[tokio::test]
async fn plan_wait_wakes_on_check_update_and_can_resume_by_worktree() -> anyhow::Result<()> {
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("plans.db"))?;
    let version = db.run(|conn| {
        let plan = submit(conn, submission("first", None, "Initial plan"))?;
        assert_eq!(store::pending_in_worktree(conn, &plan.workspace.root)?.version, plan.version);
        assert!(store::pending_in_worktree(conn, "/other/worktree").is_err());
        conn.execute("INSERT INTO checks (plan_version_id, kind, name, status, profile_json, git_dir, adr_paths_json) VALUES (?1, 'agent', 'plan-review', 'queued', '{}', '/repo/.git', '[]')", [plan.version])?;
        Ok(plan.version)
    }).await?;
    let wait = |cursor: &str, duration| {
        db.wait_for_review(
            "ticket-1".into(),
            version,
            Some(cursor.to_owned()),
            duration,
        )
    };
    let short = Duration::from_millis(20);
    let waiting = wait("queued", Duration::from_secs(5));
    tokio::pin!(waiting);
    assert!(tokio::time::timeout(short, &mut waiting).await.is_err());
    db.run(move |conn| {
        conn.execute("UPDATE checks SET status = 'failed', details = 'Rollback gap' WHERE plan_version_id = ?1", [version])?;
        Ok(())
    }).await?;
    let update = tokio::time::timeout(Duration::from_secs(3), waiting).await??;
    let store::ReviewUpdate::ChecksChanged {
        checks,
        check_cursor,
    } = update
    else {
        anyhow::bail!("expected a check change, got {update:?}");
    };
    assert_eq!(checks[0].status, Status::Failed);
    assert_eq!(checks[0].details.as_deref(), Some("Rollback gap"));
    assert!(matches!(
        wait(&check_cursor, short).await?,
        store::ReviewUpdate::Pending
    ));
    db.run(move |conn| {
        let mut other = submission("other", None, "Another plan");
        other.ticket_id = "ticket-2".into();
        let other = submit(conn, other)?;
        assert!(matches!(
            store::pending_in_worktree(conn, &other.workspace.root),
            Err(Error::Conflict(_))
        ));
        Ok(())
    })
    .await?;
    Ok(())
}

async fn review_watch(
    db: &Store,
    input: serde_json::Value,
) -> anyhow::Result<(StatusCode, Vec<u8>)> {
    let app = crate::mcp::http_router(db.clone(), "http://127.0.0.1:8401".into());
    let response = app
        .oneshot(
            Request::post("/review-wait")
                .header("host", "127.0.0.1:8402")
                .header("content-type", "application/json")
                .body(Body::from(input.to_string()))?,
        )
        .await?;
    Ok((
        response.status(),
        to_bytes(response.into_body(), usize::MAX).await?.to_vec(),
    ))
}

#[tokio::test]
async fn http_mcp_rejects_foreign_hosts_and_browser_origins() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("plans.db"))?;
    let app = crate::mcp::http_router(db, "http://127.0.0.1:8401".into());
    for (host, origin) in [
        ("external.test:8402", None),
        ("127.0.0.1:8402", Some("http://external.test")),
    ] {
        for (path, body) in [
            ("/mcp", ""),
            (
                "/review-wait",
                r#"{"kind":"plan","ticket_id":"ticket-1","version":1,"check_cursor":""}"#,
            ),
        ] {
            let mut request = Request::post(path)
                .header("host", host)
                .header("content-type", "application/json");
            if let Some(origin) = origin {
                request = request.header("origin", origin);
            }
            let response = app.clone().oneshot(request.body(Body::from(body))?).await?;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn revision_migration_preserves_existing_plans() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plans.db");
    let legacy = rusqlite::Connection::open(&path)?;
    for migration in [
        include_str!("migrations/schema.sql"),
        include_str!("migrations/metadata.sql"),
        include_str!("migrations/git.sql"),
        include_str!("migrations/trace.sql"),
        include_str!("migrations/run.sql"),
        include_str!("migrations/mcp_client.sql"),
        include_str!("migrations/revisions.sql"),
    ] {
        legacy.execute_batch(migration)?;
    }
    let input = submission("first", None, "Initial plan");
    legacy.execute(
        "INSERT INTO tickets (id,repo,root) VALUES (?1,?2,?3)",
        rusqlite::params![input.ticket_id, input.workspace.repo, input.workspace.root],
    )?;
    legacy.execute(
        "INSERT INTO versions (ticket_id,number,plan,idempotency_key,state,decided_at,git_commit,
            requester_name,requester_email,agent_name,agent_version,agent_model,agent_session_id,agent_reasoning,
            mcp_client_name,mcp_client_version)
         VALUES (?1,1,?2,'first','approved',CURRENT_TIMESTAMP,?3,'Plan Requester','requester@example.test',
                 'Pi','1.6.0','test/model','test-session','high','plan-review-stdio','1.0')",
        rusqlite::params![input.ticket_id,input.plan,input.workspace.commit],
    )?;
    drop(legacy);

    Store::open(path.clone())?
        .run(move |conn| {
            let plan = store::get(conn, 1)?;
            assert_eq!(plan.plan, input.plan);
            assert_eq!(plan.decision, Decision::Approved { feedback: None });
            assert_eq!(
                plan.requester
                    .as_ref()
                    .map(|requester| requester.email.as_str()),
                Some("requester@example.test")
            );
            let agent = plan.agent.as_ref().ok_or(Error::NotFound)?;
            assert_eq!(agent.name, "Pi");
            assert_eq!(agent.version, "1.6.0");
            assert_eq!(agent.model.as_deref(), Some("test/model"));
            assert_eq!(agent.session_id.as_deref(), Some("test-session"));
            assert_eq!(agent.reasoning.as_deref(), Some("high"));
            assert_eq!(
                plan.mcp_client.as_ref().map(|client| client.name.as_str()),
                Some("plan-review-stdio")
            );
            conn.execute(
                "INSERT INTO changes (ticket_id) VALUES (?1)",
                [&plan.ticket_id],
            )?;
            let change_id = conn.last_insert_rowid();
            assert!(is_constraint_error(conn.execute(
                "INSERT INTO changes (ticket_id) VALUES (?1)",
                [&plan.ticket_id],
            )));

            let insert_revision = |number: i64, plan_version: i64, key: &str| {
                conn.execute(
                    "INSERT INTO revisions
                     (change_id, number, plan_version_id, idempotency_key, target_branch,
                      target_sha, base_sha, head_sha)
                     VALUES (?1, ?2, ?3, ?4, 'main', ?5, ?5, ?6)",
                    rusqlite::params![
                        change_id,
                        number,
                        plan_version,
                        key,
                        plan.workspace.commit,
                        "eccb6f3a681d0f9f09a90e9422d0b77c4122c028"
                    ],
                )
            };
            insert_revision(1, plan.version, "first")?;
            assert!(is_constraint_error(insert_revision(
                1,
                plan.version,
                "duplicate-number"
            )));
            assert!(is_constraint_error(insert_revision(
                2,
                plan.version,
                "first"
            )));
            assert!(is_constraint_error(insert_revision(2, 0, "missing-plan")));
            assert!(is_constraint_error(
                conn.execute("UPDATE revisions SET state = 'approved'", [])
            ));
            conn.execute(
                "UPDATE revisions SET state = 'changes_requested', feedback = 'Add a test',
                 reviewed_by = 'Reviewer', decided_at = CURRENT_TIMESTAMP WHERE number = 1",
                [],
            )?;
            insert_revision(2, plan.version, "second")?;
            Ok(())
        })
        .await?;

    Store::open(path)?
        .run(|conn| {
            let mut query = conn.prepare("SELECT state FROM revisions ORDER BY number")?;
            let states = query
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(states, ["changes_requested", "pending"]);
            Ok(())
        })
        .await?;
    Ok(())
}

fn is_constraint_error(result: rusqlite::Result<usize>) -> bool {
    matches!(result, Err(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation))
}

#[tokio::test]
async fn revision_web_review_rejects_stale_and_unreadable_snapshots() -> anyhow::Result<()> {
    use crate::revisions;
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("plans.db"))?;
    let plan = db
        .run(|conn| {
            let plan = submit(conn, submission("first", None, "# Initial plan\n\n```mermaid\ngraph TD; A --> B\n```"))?;
            store::decide(conn, plan.version, Decision::Approved { feedback: None }, "Reviewer")?;
            conn.execute(
                "INSERT INTO changes (id, ticket_id) VALUES (1, ?1)",
                [&plan.ticket_id],
            )?;
            for number in [1, 2] {
                conn.execute(
                    "INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key,
                  target_branch, target_sha, base_sha, head_sha)
                 VALUES (1, ?1, ?2, ?1, 'main', ?3, ?3, 'unreadable')",
                    rusqlite::params![number, plan.version, plan.workspace.commit],
                )?;
                let submitted: Vec<Check> = serde_json::from_str(
                    r#"[{"name":"<check>","status":"passed"},{"name":"lint","status":"failed","details":"<failure>"},{"name":"integration","status":"skipped"}]"#,
                ).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                checks::save_submitted(conn, store::RunOwner::Revision(number), &submitted)?;
            }
            assert!(matches!(crate::comments::add(conn, store::RunOwner::Revision(2), "pi", " "), Err(Error::Invalid(_))));
            assert!(matches!(crate::comments::add(conn, store::RunOwner::Revision(42), "pi", "note"), Err(Error::NotFound)));
            let first = crate::comments::add(conn, store::RunOwner::Revision(2), "codex", "**Review note**")?;
            let second = crate::comments::add(conn, store::RunOwner::Revision(2), "pi", "Follow-up")?;
            assert_eq!(crate::comments::list(conn, store::RunOwner::Revision(2))?.iter().map(|c| c.id).collect::<Vec<_>>(), [first, second]);
            assert!(crate::comments::list(conn, store::RunOwner::Revision(1))?.is_empty());
            Ok(plan)
        })
        .await?;
    let host = "127.0.0.1:8401";
    let app = web::router(db.clone(), vec![host.into()], Some("Git Reviewer".into()));
    let request = |path: &str, feedback: Option<&str>, origin: &str| {
        Request::builder()
            .method(if feedback.is_some() { "POST" } else { "GET" })
            .uri(path)
            .header("host", host)
            .header("origin", origin)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(feedback.unwrap_or_default().to_owned()))
    };
    let origin = "http://127.0.0.1:8401";
    for (path, expected, excluded) in [
        (
            format!("/reviews/{}", plan.version),
            "Review code",
            "Review change",
        ),
        (
            "/revisions/1".into(),
            "This revision is read-only",
            "Approve revision",
        ),
        ("/".into(), "Review code: revision 2", "Revision history"),
        (
            "/revisions/2".into(),
            "Findings by root cause",
            "Revision history",
        ),
        (
            "/revisions/2?tab=revisions".into(),
            "Revision history",
            "Findings by root cause",
        ),
        (
            "/revisions/2?tab=checks".into(),
            "No findings for this review.",
            "Compare:",
        ),
        (
            "/revisions/2?tab=verification".into(),
            "&lt;check&gt;",
            "<check>",
        ),
        (
            "/revisions/2?tab=changes".into(),
            "The revision does not have valid Git snapshot IDs.",
            "Findings by root cause",
        ),
    ] {
        let response = app.clone().oneshot(request(&path, None, origin)?).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 262_144).await?;
        let body = std::str::from_utf8(&body)?;
        assert!(body.contains(expected), "{path}: {expected}");
        if path != "/" {
            let header = body
                .split_once("<header class=\"review-header\">")
                .unwrap()
                .1
                .split_once("</header>")
                .unwrap()
                .0;
            assert!(header.contains("</span>agents<span"));
            if path.starts_with("/revisions/") {
                assert!(
                    header.contains(&format!("href=\"/reviews/{}\">Plan v1</a>", plan.version))
                );
                assert!(header.contains("aria-current=\"page\">Code r"));
            } else {
                assert!(header.contains("aria-current=\"page\">Plan v1"));
            }
            assert!(
                header.contains("href=\"https://kaneo.example/eng/42\">ENG-42</a>"),
                "{path}"
            );
        }
        if path == "/revisions/2" || path.ends_with("?tab=checks") {
            assert!(!body.contains("Your Git name"));
            assert!(body.contains("<summary>Agent details</summary>"));
            assert!(body.contains("<summary>Git details</summary>"));
            let newer = body.find("<p>Follow-up</p>").unwrap();
            let older = body.find("<strong>Review note</strong>").unwrap();
            let verification = body.find("id=\"verification\"").unwrap();
            assert!(newer < older && older < verification);
            assert!(body.contains("data-harness=\"codex\""));
            assert!(!body.contains("0 passed"));
            assert!(!body.contains("0 skipped"));
            assert!(!body.contains("Submitted checks"));
            assert!(!body.contains("Agent checks"));
            assert!(body.contains("id=\"verification\""));
            assert!(body.contains("id=\"decision\""));
            assert!(!body.contains("Git diff"));
            assert!(body.contains("href=\"/revisions/2?tab=plan\">Plan</a>"));
            assert!(!body.contains("<h1>Initial plan</h1>"));
        }
        if path.ends_with("?tab=verification") {
            assert!(
                body.contains("href=\"/revisions/2?tab=overview\" aria-current=\"page\">Overview")
            );
            assert!(!body.contains("meta=snapshot"));
            assert!(body.contains("Findings by root cause"));
            for text in [
                "Previously submitted results",
                "<li>lint: failed:",
                "integration: skipped",
                "&lt;failure&gt;",
                "id=\"decision\"",
            ] {
                assert!(body.contains(text), "{path}: {text}");
            }
        }
        if path == "/" {
            assert!(body.contains("aria-label=\"Plan review\""));
            assert!(body.contains("aria-label=\"Code review\""));
            assert!(body.contains("class=\"status-pill\" data-state=\"approved\""));
            assert!(body.contains("class=\"status-pill\" data-state=\"pending\""));
        }
        if path.starts_with("/reviews/") {
            assert!(body.contains(">Review code<span aria-hidden=\"true\">→</span></a>"));
        }
        if path == "/" || path.starts_with("/reviews/") {
            let directory = if path == "/" {
                body.split_once("data-room-list-content")
                    .unwrap()
                    .1
                    .split_once("<nav class=\"command-room-controls\"")
                    .unwrap()
                    .0
            } else {
                body
            };
            assert!(directory.contains("href=\"/revisions/2\""));
            assert!(!directory.contains("href=\"/revisions/1\""));
        }
        assert!(!body.contains(excluded), "{path}: {excluded}");
        assert!(
            !body.contains(
                "<aside class=\"review-notice\" aria-label=\"A newer plan supersedes this review\">"
            ),
            "{path}"
        );
    }
    let response = app
        .clone()
        .oneshot(request("/revisions/2/changes", Some("feedback=+"), origin)?)
        .await?;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let feedback = Some("reviewer=Forged&feedback=Please+resubmit");
    for (path, origin, status) in [
        (
            "/revisions/2/changes",
            "http://foreign.test",
            StatusCode::FORBIDDEN,
        ),
        ("/revisions/1/changes", origin, StatusCode::CONFLICT),
        ("/revisions/2/approve", origin, StatusCode::CONFLICT),
        ("/revisions/2/changes", origin, StatusCode::SEE_OTHER),
        ("/revisions/2/changes", origin, StatusCode::CONFLICT),
    ] {
        let response = app
            .clone()
            .oneshot(request(path, feedback, origin)?)
            .await?;
        assert_eq!(response.status(), status, "{path}");
    }
    let response = app
        .clone()
        .oneshot(request("/revisions/2", None, origin)?)
        .await?;
    let body = to_bytes(response.into_body(), 262_144).await?;
    let body = std::str::from_utf8(&body)?;
    let (conversation, sidebar) = body
        .split_once("class=\"review-aside review-sidebar\"")
        .unwrap();
    assert!(conversation.contains("aria-label=\"Reviewer comment\""));
    assert!(conversation.contains("class=\"reviewer-icon\""));
    assert!(conversation.contains("Git Reviewer") && conversation.contains("Please resubmit"));
    assert!(!sidebar.contains("Please resubmit"));
    db.run(|conn| {
        let revision = crate::revisions::get(conn, 2)?;
        assert_eq!(revision.feedback.as_deref(), Some("Please resubmit"));
        assert_eq!(revision.reviewed_by.as_deref(), Some("Git Reviewer"));
        assert_eq!(revision.history[0].state, "changes_requested");
        Ok(())
    })
    .await?;
    let newer = db
        .run(move |conn| {
            submit(
                conn,
                submission("second", Some(plan.version), "Updated plan"),
            )
        })
        .await?;
    for id in [plan.version, newer.version] {
        let path = format!("/reviews/{id}");
        let response = app.clone().oneshot(request(&path, None, origin)?).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 262_144).await?;
        let body = std::str::from_utf8(&body)?;
        assert!(!body.contains("code-review-callout"), "{path}");
        assert_eq!(
            body.contains(">Review code<span aria-hidden=\"true\">→</span></a>"),
            id == plan.version
        );
    }
    for path in [
        "/revisions/1",
        "/revisions/2?tab=changes",
        "/revisions/2?tab=plan",
    ] {
        let response = app.clone().oneshot(request(path, None, origin)?).await?;
        assert_eq!(response.status(), StatusCode::OK);
        if path.ends_with("?tab=plan") {
            assert!(
                response.headers()["content-security-policy"]
                    .to_str()?
                    .contains("style-src 'self' 'unsafe-inline'")
            );
        }
        let body = to_bytes(response.into_body(), 262_144).await?;
        let body = std::str::from_utf8(&body)?;
        assert!(
            body.contains(
                "<aside class=\"review-notice\" aria-label=\"A newer plan supersedes this review\">"
            ),
            "{path}"
        );
        assert!(body.contains("This revision is read-only. It was submitted for plan version 1."));
        assert!(body.contains(&format!(
            "<form method=\"get\" action=\"/reviews/{}\"><button class=\"btn\" type=\"submit\" data-variant=\"outline\" data-size=\"sm\">Open current plan</button>",
            newer.version
        )));
        assert!(!body.contains("id=\"decision\""));
        if path.ends_with("?tab=plan") {
            assert!(body.contains("href=\"/revisions/2?tab=plan\" aria-current=\"page\">Plan</a>"));
            assert!(body.contains(&format!(
                "class=\"btn\" data-variant=\"outline\" data-size=\"sm\" href=\"/reviews/{}\">Open plan v1 review<span aria-hidden=\"true\">→</span></a>",
                plan.version
            )));
            let (_, tabs) = body.split_once("aria-label=\"Review content\">").unwrap();
            let (tabs, _) = tabs.split_once("</nav>").unwrap();
            assert!(tabs.ends_with(">Plan</a>"), "{tabs}");
            assert!(body.contains("<h1>Initial plan</h1>"));
            assert!(body.contains("/assets/diagrams.js"));
            assert!(!body.contains("Updated plan"));
            assert!(!body.contains("Findings by root cause"));
        }
    }
    Ok(())
}

fn git(root: &std::path::Path, args: &[&str]) -> anyhow::Result<String> {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=test@example.test",
        ])
        .args(args)
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

#[tokio::test]
async fn submits_and_retains_git_revisions_for_browser_review() -> anyhow::Result<()> {
    use crate::{
        agent_config::{Config, FactoryConfig},
        check_worker,
        git::RequesterWorktree::SubmittedRoot,
        revisions,
    };
    use std::os::unix::fs::PermissionsExt;
    use std::{fs, process::Command, time::Duration};

    fn submit_revision(
        conn: &mut rusqlite::Connection,
        input: revisions::Submission,
        worktree: crate::git::RequesterWorktree,
        config: &Config,
    ) -> Result<revisions::Status, Error> {
        revisions::submit(
            conn,
            input,
            worktree,
            ClientIdentity {
                name: "pi.dev".into(),
                version: "1.6.0".into(),
            },
            ClientIdentity {
                name: "test bridge".into(),
                version: "2".into(),
            },
            Some(config),
        )
    }

    let dir = tempfile::tempdir()?;
    let root = dir.path().join("checkout");
    fs::create_dir(&root)?;
    let root = root.canonicalize()?;
    let root_string = root
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Worktree path must be UTF-8"))?
        .to_owned();
    git(&root, &["init", "-b", "main"])?;
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:Example/Review-Repo.git",
        ],
    )?;
    git(&root, &["config", "user.name", "Code Submitter"])?;
    git(&root, &["config", "user.email", "code@example.test"])?;
    fs::write(root.join("ADR.md"), "approved constraint")?;
    fs::create_dir_all(root.join("deploy/example"))?;
    fs::write(
        root.join("deploy/example/Chart.yaml"),
        "apiVersion: v2\nname: example\nversion: 0.1.0\n",
    )?;
    git(&root, &["add", "ADR.md", "deploy/example/Chart.yaml"])?;
    git(&root, &["commit", "-m", "Plan base"])?;
    let base = git(&root, &["rev-parse", "HEAD"])?;
    git(&root, &["switch", "-c", "work"])?;
    fs::write(root.join("feature.txt"), "first\n")?;
    fs::write(root.join("ADR.md"), "proposed constraint")?;
    std::os::unix::fs::symlink("/etc/passwd", root.join("link.txt"))?;
    fs::create_dir_all(root.join("nested/.github/workflows"))?;
    fs::write(
        root.join("nested/.github/workflows/example.yml"),
        "name: Example\n",
    )?;
    git(
        &root,
        &[
            "add",
            "feature.txt",
            "ADR.md",
            "link.txt",
            "nested/.github/workflows/example.yml",
        ],
    )?;
    git(&root, &["commit", "-m", "Implement plan"])?;
    let head = git(&root, &["rev-parse", "HEAD"])?;
    let pi = dir.path().join("fake-pi");
    let shell = Command::new("sh").args(["-c", "command -v sh"]).output()?;
    anyhow::ensure!(shell.status.success(), "could not locate test shell");
    fs::write(
        &pi,
        format!(
            "#!{}\n{}",
            String::from_utf8(shell.stdout)?.trim(),
            r#"
case "$*" in
  *'Flag duplicates in the findings'*)
    case " $* " in *' --no-tools '*) ;; *) exit 1 ;; esac
    [ -z "$(ls -A)" ] || exit 1
    IFS= read -r model || exit 1
    case "$model" in *'"modelId":"gpt-6-luna"'*) ;; *) exit 1 ;; esac
    printf '%s\n' '{"type":"response","id":"model","success":true}'
    IFS= read -r prompt || exit 1
    printf '%s' "$prompt" | python3 -c '
import json, sys
input = json.loads(json.load(sys.stdin)["message"])
assert list(input) == ["findings", "known_issues"]
ids = {row["finding"]["title"]: row["id"] for row in input["findings"]}
pairs = []
if "Plan duplicate" in ids:
    primary = "Draft finding" if "Draft finding" in ids else "Plan finding"
    pairs = [[ids["Plan duplicate"], ids[primary]]]
if "Helm finding" in ids:
    assert len(ids) == 13
    pairs = [[ids["OWASP finding"], ids["ADR conflict"]], [ids["Helm follow-up"], ids["Helm finding"]]]
    assert all(kept < duplicate for duplicate, kept in pairs)
kept = {title: i for title, i in ids.items() if i not in {duplicate for duplicate, _ in pairs}}
shared = {i: "Shared cause " + str(n) for n, (_, i) in enumerate(pairs)}
text = json.dumps({"duplicates": pairs, "root_causes": [[i, shared.get(i, title)] for title, i in kept.items()], "summaries": [[i, "Shared impact " + str(n)] for n, (_, i) in enumerate(pairs)], "keys": [[i, "fixture|review|" + title.lower().replace(" ", "-")] for title, i in kept.items()]})
print(json.dumps({"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":text}]}}))
' || exit 1
    printf '%s\n' '{"type":"agent_settled","aborted":false}'
    IFS= read -r end || exit 0
    exit 0 ;;
esac
case " $* " in
  *' --no-tools '*) [ -z "$(ls -A)" ] || exit 1 ;;
  *' --no-builtin-tools --tools read,grep,find,ls --extension '*|*' --no-builtin-tools --tools read,grep,find,ls,read_docs --extension '*' --extension '*'/docs-tool.ts '*)
    if [ -e package-lock.json ]; then
      [ "$(cat feature.txt)" = second ] || exit 1
    else
      [ "$(cat feature.txt)" = first ] || exit 1
    fi
    [ "$(cat ADR.md)" = 'proposed constraint' ] || exit 1
    [ ! -L link.txt ] && [ "$(cat link.txt)" = /etc/passwd ] || exit 1
    [ ! -e .git ] && [ ! -e untracked.txt ] || exit 1 ;;
  *) exit 1 ;;
esac
case "$*" in *'Lead with'*|*'lead with the concrete risk'*) ;; *) exit 1 ;; esac
IFS= read -r model || exit 1
case "$model" in *'"modelId":"review-model"'* ) ;; *) exit 1 ;; esac
printf '%s\n' '{"type":"response","id":"model","success":true}'
IFS= read -r prompt || exit 1
if [ -e feature.txt ]; then
  case "$prompt" in *'\"diff\":['*'diff --git '*) ;; *) exit 1 ;; esac
else
  case "$prompt" in *'\"diff\"'*|*'diff --git'*|*'\"peer_reviews\"'*) exit 1 ;; esac
fi
case "$*" in
  *'Review the submitted plan against the architecture decision records'*)
    case "$prompt" in
      *'base_adrs\":[{\"path\":\"ADR.md\",\"text\":\"approved constraint\"}]'*'base_adrs_truncated\":false'*) ;;
      *) exit 1 ;;
    esac
    printf '%s\n' '{"type":"response","id":"review","success":true,"data":{"disposition":"started"}}'
    printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"{\"summary\":\"The plan respects the ADR.\",\"findings\":[],\"relevant_adrs\":[\"ADR.md\",\"missing.md\"]}"}]}}'
    printf '%s\n' '{"type":"agent_settled","aborted":false}'
    IFS= read -r end || exit 0
    exit 0 ;;
esac
if [ -e package-lock.json ]; then
  case "$prompt" in *'\"previous_human_feedback\"'*'Add a case'*'\"revision_id\":'*) ;; *) exit 1 ;; esac
  case "$*" in
    *'Review the ADRs.'*)
      case "$prompt" in *'\"previous_review\"'*'\"changed_paths\"'*'feature.txt'*'ADR conflict'*'\"head\"'*'\"revision_id\"'*) ;; *) exit 1 ;; esac
      case "$*" in *'recheck every previous finding'*) ;; *) exit 1 ;; esac ;;
    *'Helm Chart Best Practices'*)
      case "$prompt" in *'\"previous_review\"'*) exit 1 ;; esac ;;
  esac
  case "$*" in *'reviewer'*) ;; *) exit 1 ;; esac
elif [ -e feature.txt ]; then
  case "$prompt" in *'\"previous_human_feedback\"'*|*'\"previous_review\"'*) exit 1 ;; esac
fi
if [ -e feature.txt ]; then
  case "$prompt" in *'\"submitted_checks\"'*) exit 1 ;; esac
  if [ -e package-lock.json ]; then
    case "$prompt" in *'\"verification\"'*'\"earlier_revisions\"'*'21 tests passed'*) ;; *) exit 1 ;; esac
  else
    case "$prompt" in *'\"verification\"'*'12 tests passed'*) ;; *) exit 1 ;; esac
  fi
fi
case "$*" in
  *'Effective Go'*)
    case "$prompt" in *'z_language_test.go'*) ;; *) exit 1 ;; esac
    case "$prompt" in *'nested/z_language.rs'*|*'feature.txt'*) exit 1 ;; esac
    [ -f z_language_test.go ] || exit 1
    title='Go finding' ;;
  *'Rust API Guidelines'*)
    case "$prompt" in *'nested/z_language.rs'*) ;; *) exit 1 ;; esac
    case "$prompt" in *'z_language_test.go'*|*'feature.txt'*) exit 1 ;; esac
    [ -f nested/z_language.rs ] || exit 1
    title='Rust finding' ;;
  *'Review the Python source and stub changes'*)
    case "$prompt" in *'z_language.py'*'z_language.pyi'*) ;; *) exit 1 ;; esac
    case "$prompt" in *'z_language_test.go'*|*'feature.txt'*) exit 1 ;; esac
    [ -f nested/z_language.py ] && [ -f nested/z_language.pyi ] || exit 1
    title='Python finding' ;;
  *'OWASP Top 10:2025'*) title='OWASP finding' ;;
  *'Review security by design'*) title='Security design finding' ;;
  *'Review privacy by design'*)
    if [ -e package-lock.json ]; then
      case "$prompt" in *'\"diff_incomplete\":true'*) ;; *) exit 1 ;; esac
      case "$prompt" in *'diff --git a/package-lock.json'*|*'large lockfile line'*) exit 1 ;; esac
    fi
    title='Privacy design finding' ;;
  *'Effective JavaScript'*|*'directly from react.dev'*)
    case "$*" in *' --tools read,grep,find,ls,read_docs '*) ;; *) exit 1 ;; esac
    case "$prompt" in *'z_language.js'*'z_language.tsx'*) ;; *) exit 1 ;; esac
    case "$prompt" in *'nested/z_language.rs'*|*'feature.txt'*) exit 1 ;; esac
    case "$*" in
      *'Effective JavaScript'*) title='JavaScript finding' ;;
      *) title='React finding' ;;
    esac ;;
  *'Review GitHub Actions workflow changes'*)
    case "$prompt" in *'\"changed_paths\"'*'.github/workflows/ci.yml'*'diff --git a/.github/workflows/ci.yml'*) ;; *) exit 1 ;; esac
    case "$prompt" in *'feature.txt'*|*'nested/.github/workflows'*) exit 1 ;; esac
    [ -f .github/workflows/ci.yml ] || exit 1
    title='Workflow finding' ;;
  *'Helm Chart Best Practices'*)
    case "$*" in *'storage.className'*'Rendered manifests and inputs'*'Lifecycle and operator instructions'*) ;; *) exit 1 ;; esac
    case "$prompt" in *'deploy/example/values-prod.yaml'*) ;; *) exit 1 ;; esac
    case "$prompt" in *'Chart.yaml'*|*'feature.txt'*|*'z_language'*) exit 1 ;; esac
    [ -f deploy/example/Chart.yaml ] && [ -f deploy/example/values-prod.yaml ] || exit 1
    title='Helm finding' ;;
  *'exact approved plan'*)
    case "$prompt" in
      *'\"changed_paths\"'*'feature.txt'*'\"plan\":\"Implement feature\"'*) title='Plan mismatch' ;;
      *) exit 1 ;;
    esac ;;
  *)
case "$prompt" in
  *'base_adrs\":[{\"path\":\"ADR.md\",\"text\":\"approved constraint\"}]'*)
    case "$prompt" in *'\"diff\"'*) exit 1 ;; esac
    case "$prompt" in
      *'\"plan\":\"Draft feature\"'*)
        case "$prompt" in *'\"previous_review\"'*|*'\"previous_human_feedback\"'*) exit 1 ;; esac
        title='Draft finding' ;;
      *'\"plan\":\"Implement feature\"'*)
        case "$prompt" in *'\"previous_review\"'*'Draft finding'*) ;; *) exit 1 ;; esac
        case "$prompt" in *'\"previous_human_feedback\"'*'Clarify the scope'*'\"plan_version\":'*) ;; *) exit 1 ;; esac
        case "$*" in *'verify each previous finding'*'reviewer'*) ;; *) exit 1 ;; esac
        title='Plan finding' ;;
      *) exit 1 ;;
    esac ;;
  *'target_adrs\":[{\"path\":\"ADR.md\",\"text\":\"approved constraint\"}]'*)
    case "$*" in *'Do not turn uncertainty into a finding'*) ;; *) exit 1 ;; esac
    title='ADR conflict' ;;
  *) exit 1 ;;
esac ;;
esac
if [ -e feature.txt ]; then
  case "$*" in *'does not assign exclusive ownership'*) ;; *) exit 1 ;; esac
  printf '%s' "$prompt" | python3 -c '
import json, sys
input = json.loads(json.load(sys.stdin)["message"])
peers = {peer["check"]: peer["focus"] for peer in input["peer_reviews"]}
assert all(set(peer) == {"check", "focus"} for peer in input["peer_reviews"])
assert "builtin:flag-duplicates" not in peers and "builtin:adr-review" not in peers
if sys.argv[1] == "ADR conflict":
    assert "adr-review" not in peers
    assert peers["builtin:security-by-design"].startswith("Trust boundaries")
if sys.argv[1] == "Rust finding":
    assert "builtin:language-rust" not in peers
    assert peers["adr-review"] == "Checks revised code against repository ADRs"
    assert peers["builtin:helm"].startswith("Helm templates")
if "previous_human_feedback" not in input:
    assert len(peers) == 4
    assert "builtin:helm" not in peers and "builtin:language-rust" not in peers
else:
    assert len(peers) == 11
' "$title" || exit 1
fi
if [ -e package-lock.json ]; then
  : > "$PI_CODING_AGENT_DIR/started-$title"
  while [ ! -e "$PI_CODING_AGENT_DIR/release-checks" ]; do sleep 0.05; done
fi
printf '%s\n' '{"type":"response","id":"review","success":true,"data":{"disposition":"started"}}'
disposition=needs_action
if [ "$title" = 'Privacy design finding' ]; then disposition=follow_up; fi
extra=''
if [ "$title" = 'Helm finding' ]; then
  extra=',{\"disposition\":\"follow_up\",\"severity\":\"medium\",\"title\":\"Helm follow-up\",\"evidence\":\"Optional improvement.\"}'
fi
case "$title" in
    'Draft finding'|'Plan finding') extra=',{\"title\":\"Plan duplicate\",\"severity\":\"medium\",\"disposition\":\"needs_action\",\"evidence\":\"Same risk, different evidence.\"}' ;;
esac
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"{\"summary\":\"A focused <summary>.\",\"findings\":[{\"severity\":\"medium\",\"disposition\":\"'"$disposition"'\",\"title\":\"'"$title"'\",\"evidence\":\"<not HTML>.\\n\\n**Fix:** Check the result.\",\"change_evidence\":\"This submission changes feature.txt.\",\"path\":\"feature.txt\",\"line\":1,\"adr\":\"ADR.md\"}'"$extra"']}"}]}}'
printf '%s\n' '{"type":"agent_settled","aborted":false}'
IFS= read -r end || exit 0
"#
        ),
    )?;
    fs::set_permissions(&pi, fs::Permissions::from_mode(0o700))?;
    fs::write(dir.path().join("review.md"), "Review the ADRs.")?;
    let config_dir = dir.path().join(".config/software-factory");
    fs::create_dir_all(&config_dir)?;
    fs::rename(dir.path().join("review.md"), config_dir.join("review.md"))?;
    let config_file = config_dir.join("factory.toml");
    fs::write(
        &config_file,
        format!(
            r#"
pi = {:?}
pi_agent_dir = {:?}
review_model = "fixture/review-model"
[agents.adr-review]
runner = "pi"
model = "fixture/review-model"
prompt_file = "review.md"
review_focus = "Checks revised code against repository ADRs"
tools = ["read", "grep", "find", "ls"]
output = "review-findings"
timeout_seconds = 5
[[workflows]]
on = "revision.submitted"
agent = "adr-review"
repositories = ["github:example/review-repo"]
adr_paths = ["ADR.md"]
[[workflows]]
on = "plan.submitted"
agent = "builtin:adr-review"
repositories = ["github:example/review-repo"]
[agents.plan-review]
runner = "pi"
model = "fixture/review-model"
prompt_file = "review.md"
tools = []
output = "review-findings"
timeout_seconds = 5
[[workflows]]
on = "plan.submitted"
agent = "plan-review"
repositories = ["github:example/review-repo"]
adr_paths = ["ADR.md"]
"#,
            pi,
            dir.path()
        ),
    )?;
    let config = FactoryConfig::discover(None, Some(dir.path()))?
        .agents
        .ok_or_else(|| anyhow::anyhow!("default agent workflow should be active"))?;
    let invalid_config = config_dir.join("invalid.toml");
    let invalid = fs::read_to_string(&config_file)?
        + r#"
[[workflows]]
on = "plan.submitted"
agent = "builtin:plan-alignment"
repositories = ["github:example/review-repo"]
"#;
    fs::write(&invalid_config, invalid)?;
    let error = FactoryConfig::discover(Some(&invalid_config), None)
        .expect_err("plan alignment requires a revision");
    assert!(format!("{error:#}").contains("builtin:plan-alignment requires"));
    let db = Store::open(dir.path().join("plans.db"))?;
    let request = move |plan_version_id,
                        expected_revision: Option<i64>,
                        idempotency_key: &str,
                        head_sha: &str| revisions::Submission {
        automatic_rework: false,
        addressed_root_cause_ids: vec![],
        title: expected_revision.map(|_| "Fix the forwarding regression".to_owned()),
        ticket_id: "ticket-1".into(),
        plan_version_id: Some(plan_version_id),
        worktree_root: root_string.clone(),
        head_sha: head_sha.into(),
        target_ref: "refs/heads/main".into(),
        expected_revision,
        idempotency_key: idempotency_key.into(),
        harness: None,
        agent_model: "test/code-model".into(),
        agent_session_id: Some("code-session".into()),
        agent_reasoning: Some("medium".into()),
        verification: Some(revisions::Verification {
            note: if expected_revision.is_some() {
                "- **21 tests passed** via `cargo test`.\n- Production <ingress> not verified."
            } else {
                "12 tests passed."
            }
            .into(),
            earlier_revisions: expected_revision.into_iter().collect(),
        }),
        attachments: if expected_revision.is_none() {
            vec![
                crate::attachments::Input::Image {
                    name: "Before screenshot.png".into(),
                    media_type: crate::attachments::ImageType::Png,
                    base64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a0yQAAAAASUVORK5CYII=".into(),
                },
                crate::attachments::Input::Markdown { name: "Run notes".into(), content: "## Human-only evidence".into() },
                crate::attachments::Input::Link { name: "Demo URL".into(), url: "https://example.test/demo".into() },
            ]
        } else {
            Vec::new()
        },
        checks: Vec::new(),
    };
    let dir_for_unmatched = tempfile::tempdir()?;
    git(dir_for_unmatched.path(), &["init"])?;
    let (draft, plan, first) = db
        .run({
            let (base, head, root, request) =
                (base.clone(), head.clone(), root.clone(), request.clone());
            let config = config.clone();
            move |conn| {
                let input = |key, previous, text| {
                    let mut input = submission(key, previous, text);
                    input.workspace.root = request(0, None, "", "").worktree_root;
                    input.workspace.commit = Some(base.clone());
                    input
                };
                let mut unmatched = input("unmatched", None, "Another repository");
                unmatched.ticket_id = "other-ticket".into();
                unmatched.workspace.root = dir_for_unmatched.path().to_string_lossy().into_owned();
                let unmatched = submit_plan(conn, unmatched, Some(&config))?.version;
                assert!(checks::list(conn, store::RunOwner::Plan(unmatched))?.is_empty());
                let draft =
                    submit_plan(conn, input("draft", None, "Draft feature"), Some(&config))?
                        .version;
                store::decide(
                    conn,
                    draft,
                    Decision::request_changes("Clarify the scope")?,
                    "Reviewer",
                )?;
                let plan = submit_plan(
                    conn,
                    input("plan", Some(draft), "Implement feature"),
                    Some(&config),
                )?
                .version;
                let retry = submit_plan(
                    conn,
                    input("plan", Some(draft), "Implement feature"),
                    Some(&config),
                )?;
                assert_eq!(retry.version, plan);
                let runs = checks::list(conn, store::RunOwner::Plan(plan))?;
                assert_eq!(runs.len(), 3);
                assert!(runs.iter().all(|run| run.status == Status::Queued));
                assert!(revisions::latest_status(conn, "ticket-1")?.is_none());
                assert!(matches!(
                    submit_revision(
                        conn,
                        request(plan, None, "first", &head),
                        SubmittedRoot,
                        &config
                    ),
                    Err(Error::Conflict(_))
                ));
                store::decide(
                    conn,
                    plan,
                    Decision::Approved { feedback: None },
                    "Reviewer",
                )?;
                let mut wrong_tree = request(plan, None, "first", &head);
                wrong_tree.worktree_root.push_str("/elsewhere");
                assert!(matches!(
                    submit_revision(conn, wrong_tree, SubmittedRoot, &config),
                    Err(Error::Conflict(_))
                ));
                assert!(matches!(
                    submit_revision(
                        conn,
                        request(plan, None, "first", &base),
                        SubmittedRoot,
                        &config
                    ),
                    Err(Error::Conflict(_))
                ));
                let dirty = root.join("untracked.txt");
                fs::write(&dirty, "untracked").expect("write fixture");
                assert!(matches!(
                    submit_revision(
                        conn,
                        request(plan, None, "first", &head),
                        SubmittedRoot,
                        &config
                    ),
                    Err(Error::Conflict(_))
                ));
                fs::remove_file(dirty).expect("clean fixture");
                let first = submit_revision(
                    conn,
                    request(plan, None, "first", &head),
                    SubmittedRoot,
                    &config,
                )?;
                let retry = submit_revision(
                    conn,
                    request(plan, None, "first", &head),
                    SubmittedRoot,
                    &config,
                )?;
                assert_eq!(first.revision_id, retry.revision_id);
                assert_eq!(first.attachments, retry.attachments);
                assert_eq!(first.attachments.len(), 3);
                let mut changed_retry = request(plan, None, "first", &head);
                changed_retry.attachments.clear();
                assert!(matches!(
                    submit_revision(conn, changed_retry, SubmittedRoot, &config),
                    Err(Error::Conflict(_))
                ));
                let runs = checks::list(conn, store::RunOwner::Revision(first.revision_id))?;
                assert_eq!(runs.len(), 6);
                assert!(
                    !runs
                        .iter()
                        .any(|check| check.name == "builtin:github-workflows")
                );
                assert_eq!(first.checks.len(), 6);
                for name in [
                    "builtin:plan-alignment",
                    "builtin:owasp",
                    "builtin:security-by-design",
                    "builtin:privacy-by-design",
                ] {
                    assert!(runs.iter().any(|check| check.name == name));
                }
                assert_eq!(
                    first.verification.as_ref().map(|v| v.note.as_str()),
                    Some("12 tests passed.")
                );
                assert!(
                    runs.iter()
                        .all(|check| check.kind == Kind::Agent && check.status == Status::Queued)
                );
                assert_eq!(first.base_sha, base);
                assert_eq!(first.target_sha, base);
                assert_eq!(first.head_sha, head);
                assert_eq!(
                    first
                        .run
                        .agent
                        .as_ref()
                        .and_then(|agent| agent.model.as_deref()),
                    Some("test/code-model")
                );
                assert_eq!(
                    first
                        .run
                        .requester
                        .as_ref()
                        .map(|requester| requester.name.as_str()),
                    Some("Code Submitter")
                );
                assert_eq!(
                    first
                        .run
                        .mcp_client
                        .as_ref()
                        .map(|client| client.name.as_str()),
                    Some("test bridge")
                );
                assert_eq!(first.run, retry.run);
                let mut changed_model = request(plan, None, "first", &head);
                changed_model.agent_model = "different/model".into();
                assert!(matches!(
                    submit_revision(conn, changed_model, SubmittedRoot, &config),
                    Err(Error::Conflict(_))
                ));
                let mut different = request(plan, None, "first", &head);
                different.verification = None;
                assert!(matches!(
                    submit_revision(conn, different, SubmittedRoot, &config),
                    Err(Error::Conflict(_))
                ));
                Ok((draft, plan, first.revision_id))
            }
        })
        .await?;
    let review_page = |path: String| {
        let db = db.clone();
        async move {
            let response = web::router(db, vec!["127.0.0.1:8401".into()], None)
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header("host", "127.0.0.1:8401")
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::OK);
            Ok::<_, anyhow::Error>(String::from_utf8(
                to_bytes(response.into_body(), usize::MAX).await?.to_vec(),
            )?)
        }
    };
    let revision_page = || review_page(format!("/revisions/{first}"));
    let overview = revision_page().await?;
    for value in [
        "Before screenshot.png",
        "<h2>Human-only evidence</h2>",
        "https://example.test/demo",
    ] {
        assert!(overview.contains(value), "missing {value}");
    }
    let image = web::router(db.clone(), vec!["127.0.0.1:8401".into()], None)
        .oneshot(
            Request::get(format!("/revisions/{first}/attachments/0"))
                .header("host", "127.0.0.1:8401")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(image.status(), StatusCode::OK);
    assert_eq!(image.headers()["content-type"], "image/png");
    assert_eq!(image.headers()["x-content-type-options"], "nosniff");
    assert!(
        to_bytes(image.into_body(), 262_144)
            .await?
            .starts_with(b"\x89PNG")
    );

    let overview_has = |label| {
        let page = review_page("/".into());
        async move {
            Ok::<_, anyhow::Error>(page.await?.contains(&format!(
                "class=\"status-pill\" data-state=\"pending\">{label}</span>"
            )))
        }
    };
    assert!(overview_has("Checking").await?);
    let body = revision_page().await?;
    assert!(body.contains("data-state=\"pending\" data-variant=\"secondary\">Checking</span>"));
    assert!(body.contains(&format!("data-events=\"/revisions/{first}/check-events\"")));
    assert!(!body.contains("Refresh status"));
    let checks_url = format!("/reviews/{plan}?tab=checks");
    let body = review_page(checks_url.clone()).await?;
    assert!(body.contains("Queued"));
    assert!(body.contains(&format!("data-events=\"/reviews/{plan}/check-events\"")));
    assert!(!body.contains("Refresh status"));
    git(&root, &["switch", "-c", "after-submit"])?;
    fs::write(root.join("feature.txt"), "not the submitted content\n")?;
    git(
        &root,
        &["commit", "-am", "Advance checkout after submission"],
    )?;
    fs::write(root.join("untracked.txt"), "untracked\n")?;
    let initial = revisions::wait(&db, "ticket-1".into(), first, None, Duration::ZERO).await?;
    let initial_cursor = checks::cursor(&initial.checks);
    let worker = tokio::spawn(check_worker::work(db.clone(), config.clone()));
    let updated = tokio::time::timeout(
        Duration::from_secs(3),
        revisions::wait(
            &db,
            "ticket-1".into(),
            first,
            Some(initial_cursor.clone()),
            Duration::from_secs(20),
        ),
    )
    .await??;
    assert_eq!(updated.decision, Decision::Pending);
    assert_ne!(checks::cursor(&updated.checks), initial_cursor);
    let db_ref = &db;
    let completed_checks = |id| {
        tokio::time::timeout(Duration::from_secs(8), async move {
            loop {
                let runs = db_ref
                    .run(move |conn| Ok(checks::list(conn, store::RunOwner::Revision(id))?))
                    .await?;
                if runs.iter().all(|check| !check.status.pending()) {
                    break Ok::<_, Error>(runs);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
    };
    let result = completed_checks(first).await;
    worker.abort();
    git(&root, &["switch", "work"])?;
    fs::remove_file(root.join("untracked.txt"))?;
    let runs = result??;
    for (name, finding) in [
        ("adr-review", "ADR conflict"),
        ("builtin:plan-alignment", "Plan mismatch"),
    ] {
        let check = runs
            .iter()
            .find(|check| check.name == name)
            .ok_or_else(|| anyhow::anyhow!("missing {name} check"))?;
        assert_eq!(check.status, Status::Failed, "{:?}", check.error);
        assert_eq!(check.findings[0].title, finding);
    }
    let (status, body) = review_watch(&db, serde_json::json!({
        "kind":"revision", "ticket_id":"ticket-1", "revision_id":first, "check_cursor":initial_cursor,
    })).await?;
    assert_eq!(status, StatusCode::OK);
    let update: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(update["status"], "checks_changed");
    assert_eq!(update["check_cursor"], checks::cursor(&runs));
    assert!(revision_page().await?.contains(">Review needed</span>"));
    assert!(overview_has("Review needed").await?);
    for (activity, badge) in [
        ("fixing", "Agent revising"),
        ("waiting", "Review needed"),
        ("fixing", "Agent revising"),
    ] {
        let response = review_watch(
            &db,
            serde_json::json!({
                "kind":"revision", "ticket_id":"ticket-1", "revision_id":first,
                "check_cursor":"", "activity":activity,
            }),
        )
        .await?;
        assert_eq!(response.0, StatusCode::OK);
        let body = revision_page().await?;
        assert!(body.contains(&format!(">{badge}</span>")));
        assert!(overview_has(badge).await?);
        assert!(!body.contains("Automatic revision limit reached."));
    }
    let legacy_activity = review_watch(
        &db,
        serde_json::json!({
            "kind":"revision", "ticket_id":"ticket-1", "revision_id":first,
            "check_cursor":"", "activity":"revision_limit",
        }),
    )
    .await?;
    assert_eq!(legacy_activity.0, StatusCode::UNPROCESSABLE_ENTITY);
    db.run(move |conn| {
        conn.execute(
            "UPDATE revisions SET fixing_until = unixepoch() - 1, revision_limit_reached = 1 WHERE id = ?1",
            [first],
        )?;
        Ok(())
    })
    .await?;
    assert!(revision_page().await?.contains(">Review needed</span>"));
    for (id, finding) in [(draft, "Draft finding"), (plan, "Plan finding")] {
        let runs = db
            .run(move |conn| Ok(checks::list(conn, store::RunOwner::Plan(id))?))
            .await?;
        assert_eq!(runs.len(), 3);
        let check = &runs[0];
        assert_eq!(check.name, "builtin:adr-review");
        assert_eq!(check.status, Status::Passed, "{:?}", check.error);
        assert!(check.findings.is_empty());
        assert_eq!(runs[1].status, Status::Failed, "{:?}", runs[1].error);
        assert_eq!(runs[1].findings[0].title, finding);
        assert_eq!(runs[2].name, crate::agent_config::DUPLICATE_REVIEW);
        assert_eq!(runs[2].status, Status::Passed, "{:?}", runs[2].error);
        let groups = checks::finding_groups(&runs);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].root_cause, "Shared cause 0");
        assert_eq!(groups[0].reports.len(), 2);
        let body = review_page(format!("/reviews/{id}?tab=checks")).await?;
        for value in [
            "Review results",
            "Findings by root cause",
            &format!("<span class=\"check-description\"><strong>{finding}</strong></span>"),
            "Shared impact 0",
            "2 reports",
            "Individual checks",
            "<dt>Model</dt><dd><code>fixture/review-model</code>",
            "1 need action",
            "data-check-state=\"failed\">1 finding</span>",
            "A focused &lt;summary&gt;.",
            finding,
            "&lt;not HTML&gt;.",
            "<p><strong>Fix:</strong> Check the result.</p>",
        ] {
            assert!(body.contains(value), "missing {value}");
        }
        assert!(!body.contains("Checks need attention"));
        assert_eq!(body.matches("class=\"check-summary\"").count(), 1);
        assert!(body.contains("ADR review"));
        assert!(body.contains("<span class=\"plan-attachment-name\">ADR.md</span>"));
        assert!(body.contains("<p>approved constraint</p>"));
        assert!(!body.contains("proposed constraint"));
        assert!(!body.contains("missing.md"));
        assert!(!body.contains("ADR conflict"));
        assert!(!body.contains("Copy as markdown"));
        assert!(!body.contains("Refresh status"));
    }
    let body = review_page(format!("/revisions/{first}?tab=checks")).await?;
    assert!(!body.contains("Agent · Advisory"));
    assert!(!body.contains("Copy as markdown"));
    assert!(!body.contains("Reviewed with"));
    assert!(body.contains("<dt>Profile</dt><dd><code>builtin:plan-alignment</code>"));
    for value in [
        "adr-review",
        "Plan alignment",
        "Plan mismatch",
        "fixture/review-model",
        "<details class=\"agent-check\"",
        "<dt>Model</dt><dd><code>fixture/review-model</code>",
        "<span class=\"check-tag\" data-check-state=\"advisory\">Medium</span>",
        "Findings by root cause",
        "?tab=changes#file-2",
        "ADR conflict",
        "&lt;not HTML&gt;",
    ] {
        assert!(body.contains(value), "missing {value}");
    }
    for sha in [&head, &base] {
        assert_eq!(
            git(
                &root,
                &[
                    "rev-parse",
                    &format!("refs/software-factory/snapshots/{sha}")
                ]
            )?,
            *sha
        );
    }
    let poll = |id| revisions::wait(&db, "ticket-1".into(), id, None, Duration::ZERO);
    assert!(
        !revision_page()
            .await?
            .contains("Automatic revision limit reached.")
    );
    let automatic = poll(first).await?;
    assert_eq!(automatic.decision, Decision::Pending);
    assert!(automatic.can_auto_revise);
    assert_eq!(automatic.stage, "automatic_rework");
    let wire = serde_json::to_value(&automatic)?;
    assert!(wire.get("automatic_revisions_used").is_none());
    assert!(wire["workflow"].get("max_automatic_revisions").is_none());
    let picked = automatic
        .finding_groups
        .iter()
        .find(|group| group.actionable)
        .unwrap();
    let selection = picked.id;
    let expected_cause = picked.root_cause.clone();
    let expected_title = &picked.reports[0].finding.title;
    let issue_id = automatic
        .finding_budgets
        .iter()
        .find(|row| row.group_id == selection)
        .expect("budget for selected finding")
        .root_cause_id;
    db.run(move |conn| {
        // Simulate a saved human-pickup workflow and an older automatic round.
        conn.execute(
            "UPDATE revisions SET automatic_rework = 1 WHERE id = ?1",
            [first],
        )?;
        conn.execute(
            "UPDATE workflow_runs SET policy = json_set(policy, '$.max_automatic_revisions', 1,
                '$.finding_pickup', 'human') WHERE ticket_id = 'ticket-1'",
            [],
        )?;
        Ok(())
    })
    .await?;
    assert!(!poll(first).await?.can_auto_revise);
    let page = review_page(format!("/revisions/{first}")).await?;
    assert!(page.contains("Waiting for a human decision"));
    assert!(page.contains(&format!("name=\"group-{selection}\" value=\"yes\"")));
    assert!(page.contains(&format!("Dismiss issue: {expected_title}")));
    let browser = web::router(
        db.clone(),
        vec!["127.0.0.1:8401".into()],
        Some("Reviewer".into()),
    );
    let request_changes = |body: String| {
        browser.clone().oneshot(
            Request::post(format!("/revisions/{first}/changes"))
                .header("host", "127.0.0.1:8401")
                .header("origin", "http://127.0.0.1:8401")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
    };
    let dismissal = |dismissed: bool, origin: &str| {
        browser.clone().oneshot(
            Request::post(format!("/revisions/{first}/findings/{issue_id}/dismiss"))
                .header("host", "127.0.0.1:8401")
                .header("origin", origin)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("dismissed={dismissed}")))
                .unwrap(),
        )
    };
    assert_eq!(
        dismissal(true, "http://wrong.invalid").await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        dismissal(true, "http://127.0.0.1:8401").await?.status(),
        StatusCode::SEE_OTHER
    );
    let dismissed = poll(first).await?;
    assert_eq!(dismissed.decision, Decision::Pending);
    assert!(
        dismissed
            .finding_budgets
            .iter()
            .any(|row| row.root_cause_id == issue_id && row.dismissed && !row.available())
    );
    assert!(
        !dismissed
            .finding_groups
            .iter()
            .find(|row| row.id == selection)
            .unwrap()
            .actionable
    );
    let dismissed_page = review_page(format!("/revisions/{first}")).await?;
    assert!(dismissed_page.contains("Dismissed issues (1)"));
    assert!(dismissed_page.contains(&format!("Undo dismissal: {expected_title}")));
    assert!(!dismissed_page.contains(&format!("name=\"group-{selection}\" value=\"yes\"")));
    assert_eq!(
        request_changes(format!("finding-selection=yes&group-{selection}=yes"))
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        dismissal(false, "http://127.0.0.1:8401").await?.status(),
        StatusCode::SEE_OTHER
    );
    assert!(
        !review_page(format!("/revisions/{first}"))
            .await?
            .contains("Dismissed issues (1)")
    );
    assert!(page.contains("name=\"finding-selection\" value=\"yes\""));
    let actionable = automatic
        .finding_groups
        .iter()
        .filter(|group| group.actionable)
        .count();
    assert!(actionable > 1);
    assert_eq!(
        request_changes("finding-selection=yes&feedback=Add+a+case".into())
            .await?
            .status(),
        StatusCode::SEE_OTHER
    );
    let page = review_page(format!("/revisions/{first}")).await?;
    assert!(page.contains(&format!(
        "Excluded findings (<span data-excluded-count>{actionable}</span>)"
    )));
    assert!(!page.contains("need action"));
    db.run(move |conn| {
        conn.execute(
            "UPDATE revisions SET state = 'pending', feedback = NULL, reviewed_by = NULL,
            decided_at = NULL, selected_groups_json = NULL WHERE id = ?1",
            [first],
        )?;
        Ok(())
    })
    .await?;
    for (group, expected) in [
        (0, StatusCode::UNPROCESSABLE_ENTITY),
        (selection, StatusCode::SEE_OTHER),
    ] {
        let response = request_changes(format!(
            "finding-selection=yes&group-{group}=yes&feedback=Add+a+case"
        ))
        .await?;
        assert_eq!(response.status(), expected);
    }
    let assert_exclusions = |page: &str| {
        assert!(page.contains(">1 need action</span>"));
        let (included, excluded) = page.split_once("id=\"excluded-findings\"").unwrap();
        assert!(included.contains(&format!("data-group=\"{selection}\"")));
        assert!(!excluded.contains(&format!("data-group=\"{selection}\"")));
        assert_eq!(excluded.matches(">Excluded</span>").count(), actionable - 1);
        assert!(!excluded.contains("finding-pickup"));
    };
    assert_exclusions(&review_page(format!("/revisions/{first}")).await?);
    db.run(move |conn| {
        conn.execute(
            "UPDATE revisions SET selected_groups_json = NULL WHERE id = ?1",
            [first],
        )?;
        Ok(())
    })
    .await?;
    assert_exclusions(&review_page(format!("/revisions/{first}")).await?);
    let Decision::ChangesRequested { feedback } = poll(first).await?.decision else {
        panic!("expected human feedback")
    };
    assert!(feedback.contains(&format!("- Group {selection}: {expected_cause}")));
    assert!(feedback.ends_with("Add a case"));
    db.run(move |conn| {
        conn.execute("UPDATE workflow_runs SET policy = json_set(policy, '$.finding_pickup', 'automatic') WHERE ticket_id = 'ticket-1'", [])?;
        Ok(())
    }).await?;

    fs::write(root.join("feature.txt"), "second\n")?;
    fs::write(
        root.join("package-lock.json"),
        "large lockfile line\n".repeat(40_000),
    )?;
    fs::write(
        root.join("z-smoke.txt"),
        "Visible after the oversized diff\n",
    )?;
    fs::write(root.join("z_language_test.go"), "package example\n")?;
    fs::create_dir_all(root.join(".github/workflows"))?;
    fs::write(root.join(".github/workflows/ci.yml"), "name: CI\n")?;
    fs::write(
        root.join("nested/.github/workflows/example.yml"),
        "name: Updated example\n",
    )?;
    fs::write(root.join("nested/z_language.rs"), "fn example() {}\n")?;
    fs::write(root.join("nested/z_language.py"), "value = 1\n")?;
    fs::write(root.join("nested/z_language.pyi"), "value: int\n")?;
    fs::write(
        root.join("nested/z_language.js"),
        "export const value = 1;\n",
    )?;
    fs::write(
        root.join("nested/z_language.tsx"),
        "export const View = () => <div />;\n",
    )?;
    fs::write(root.join("deploy/example/values-prod.yaml"), "env: prod\n")?;
    git(&root, &["add", "."])?;
    git(&root, &["commit", "-m", "Address feedback"])?;
    let next_head = git(&root, &["rev-parse", "HEAD"])?;
    let worker_config = config.clone();
    let second = db
        .run(move |conn| {
            assert!(matches!(
                submit_revision(
                    conn,
                    request(plan, None, "second", &next_head),
                    SubmittedRoot,
                    &config
                ),
                Err(Error::Conflict(_))
            ));
            let mut invalid = request(plan, Some(first), "second", &next_head);
            invalid
                .verification
                .as_mut()
                .expect("verification fixture")
                .earlier_revisions = vec![i64::MAX];
            assert!(matches!(
                submit_revision(conn, invalid, SubmittedRoot, &config),
                Err(Error::Invalid(_))
            ));
            let second = submit_revision(
                conn,
                request(plan, Some(first), "second", &next_head),
                SubmittedRoot,
                &config,
            )?;
            let retry = submit_revision(
                conn,
                request(plan, Some(first), "second", &next_head),
                SubmittedRoot,
                &config,
            )?;
            assert_eq!(second.revision_id, retry.revision_id);
            assert_eq!(second.number, 2);
            assert!(second.attachments.is_empty());
            let mut automatic = request(plan, Some(second.revision_id), "automatic", &next_head);
            automatic.automatic_rework = true;
            automatic.addressed_root_cause_ids = vec![issue_id];
            assert!(matches!(
                submit_revision(conn, automatic, SubmittedRoot, &config),
                Err(Error::Conflict(message)) if message.contains("requires finished, current findings")
            ));
            assert_eq!(
                second.title.as_deref(),
                Some("Fix the forwarding regression")
            );
            assert_eq!(second.title, retry.title);
            Ok(second.revision_id)
        })
        .await?;
    assert!(
        !review_page(format!("/revisions/{second}"))
            .await?
            .contains("Before screenshot.png")
    );
    assert!(
        review_page(format!("/revisions/{second}?tab=changes"))
            .await?
            .contains("Removed: </strong>Before screenshot.png")
    );
    assert!(revision_page().await?.contains("Before screenshot.png"));
    let worker = tokio::spawn(check_worker::work(db.clone(), worker_config.clone()));
    let other_worker = tokio::spawn(check_worker::work(db.clone(), worker_config));
    let slots = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let started = fs::read_dir(dir.path())?
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("started-"))
                .count();
            if started >= 5 {
                assert_eq!(started, 5);
                let runs = db
                    .run(move |conn| Ok(checks::list(conn, store::RunOwner::Revision(second))?))
                    .await?;
                return Ok::<_, anyhow::Error>(runs);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    assert_eq!(
        slots
            .iter()
            .filter(|check| check.status == Status::Running)
            .count(),
        5
    );
    assert_eq!(
        slots
            .iter()
            .filter(|check| check.status == Status::Queued)
            .count(),
        8
    );
    assert_eq!(slots.last().map(|check| check.status), Some(Status::Queued));
    fs::write(dir.path().join("release-checks"), "")?;
    let result = completed_checks(second).await;

    worker.abort();
    other_worker.abort();
    let runs = result??;
    let status = poll(second).await?;
    assert!(
        status.can_auto_revise,
        "the historical count must not block new findings"
    );
    assert_eq!(status.stage, "automatic_rework");
    assert!(
        status
            .finding_budgets
            .iter()
            .any(|row| row.root_cause_id == issue_id
                && row.human_decision.as_deref() == Some("requested")
                && row.attempts == 1
                && row.budget == 10)
    );
    assert_eq!(runs.len(), 13);
    assert_eq!(
        runs.last().and_then(|check| check.details.as_deref()),
        Some("Duplicate findings flagged: 2.")
    );
    for (name, finding) in [
        ("adr-review", "ADR conflict"),
        ("builtin:plan-alignment", "Plan mismatch"),
        ("builtin:language-go", "Go finding"),
        ("builtin:language-rust", "Rust finding"),
        ("builtin:language-javascript", "JavaScript finding"),
        ("builtin:framework-react", "React finding"),
        ("builtin:helm", "Helm finding"),
        ("builtin:github-workflows", "Workflow finding"),
        ("builtin:language-python", "Python finding"),
        ("builtin:owasp", "OWASP finding"),
        ("builtin:security-by-design", "Security design finding"),
        ("builtin:privacy-by-design", "Privacy design finding"),
    ] {
        let check = runs
            .iter()
            .find(|check| check.name == name)
            .ok_or_else(|| anyhow::anyhow!("missing {name} check"))?;
        let status = match name {
            "builtin:privacy-by-design" => Status::Passed,
            "builtin:owasp" => Status::Duplicate,
            _ => Status::Failed,
        };
        assert_eq!(check.status, status, "{:?}", check.error);
        assert_eq!(
            check.findings[0].disposition.needs_action(),
            status == Status::Failed
        );
        assert_eq!(check.findings[0].title, finding);
    }
    let body = review_page(format!("/revisions/{second}?tab=verification")).await?;
    assert!(
        body.contains("<li><strong>21 tests passed</strong> via <code>cargo test</code>.</li>")
    );
    assert!(body.contains("<li>Production &lt;ingress&gt; not verified.</li>"));
    assert!(body.contains(&format!(
        "href=\"/revisions/{first}?tab=overview#verification\""
    )));
    assert!(!body.contains("Submitted checks"));
    let history = review_page(format!("/revisions/{second}?tab=revisions")).await?;
    assert!(history.contains("data-page-size=\"10\""));
    let history_path = format!(
        "href=\"/revisions/{second}\" aria-current=\"page\">Fix the forwarding regression</a>"
    );
    assert!(history.contains(&history_path));
    assert!(history.find(&history_path).unwrap() < history.find("Implement plan").unwrap());
    assert!(history.contains("Submitted <time"));
    let first_changes = review_page(format!("/revisions/{first}?tab=changes")).await?;
    assert!(first_changes.contains("+proposed constraint"));
    assert!(!first_changes.contains("Compare changes"));

    let all_changes =
        review_page(format!("/revisions/{second}?tab=changes&comparison=all")).await?;
    assert!(all_changes.contains("+proposed constraint"));
    assert!(all_changes.contains("value=\"all\" selected>All changes against"));
    assert!(!all_changes.contains("-first"));
    assert!(all_changes.contains(&format!(
        "href=\"/revisions/{second}/files?comparison=all\""
    )));
    assert!(!all_changes.contains("/assets/review-files.js"));
    let source = review_page(format!("/revisions/{second}/files?comparison=previous")).await?;
    assert!(source.contains("Changes since the last revision"));
    assert!(source.contains("name: CI"));
    assert!(source.contains("data-highlight-path=\".github/workflows/ci.yml\""));
    assert!(source.contains("<details open>"));
    assert!(source.contains("title=\"nested/z_language.rs\""));
    assert!(source.contains("aria-current=\"page\""));
    assert!(!source.contains("title=\"ADR.md\""));
    assert!(!source.contains("title=\"link.txt\""));
    let all_files = review_page(format!("/revisions/{second}/files?comparison=all")).await?;
    assert!(all_files.contains("title=\"ADR.md\""));
    assert!(all_files.contains("title=\"link.txt\""));
    assert!(all_files.contains("?tab=changes&amp;comparison=all"));
    let checks = review_page(format!("/revisions/{second}?tab=checks")).await?;
    assert!(!checks.contains("<h1>Fix the forwarding regression</h1>"));
    assert!(checks.contains("?tab=changes&amp;comparison=all#file-4"));
    assert!(checks.contains("Findings by root cause"));
    assert!(!checks.contains("Checks need attention"));
    assert!(!checks.contains("id=\"show-checks\""));
    assert!(!checks.contains("Duplicate findings flagged: 2."));
    assert_eq!(
        checks.matches("<section class=\"card check-card\"").count(),
        1
    );
    assert!(!checks.contains("0 skipped"));
    let grouped = poll(second).await?.finding_groups;
    let shared = grouped
        .iter()
        .find(|group| group.root_cause == "Shared cause 0")
        .unwrap();
    assert!(shared.actionable);
    assert_eq!(shared.summary.as_deref(), Some("Shared impact 0"));
    assert!(checks.contains(&format!("href=\"#finding-source-{}-1\"", shared.id)));
    assert!(checks.contains(&format!("id=\"finding-source-{}-1\"", shared.id)));
    assert!(
        checks.contains("<li class=\"finding-report\"><details class=\"agent-check\"><summary")
    );
    assert_eq!(shared.reports.len(), 2);
    assert_eq!(shared.reports[0].finding.title, "ADR conflict");
    assert_eq!(shared.reports[1].finding.title, "OWASP finding");
    let large_revision = review_page(format!("/revisions/{second}?tab=changes")).await?;
    assert!(large_revision.contains("value=\"previous\" selected>Since last revision"));
    assert!(large_revision.contains("-first"));
    assert!(large_revision.contains("+second"));
    assert!(!large_revision.contains("+proposed constraint"));
    assert!(large_revision.contains("/patch?comparison=previous"));
    assert!(large_revision.contains("too large for the inline preview"));
    assert!(large_revision.contains("package-lock.json"));
    assert!(!large_revision.contains("+large lockfile line"));
    assert!(large_revision.contains("+Visible after the oversized diff"));
    let revision_tabs = large_revision
        .split_once("aria-label=\"Review content\"")
        .and_then(|(_, rest)| rest.split_once("</nav>"))
        .map(|(tabs, _)| tabs)
        .ok_or_else(|| anyhow::anyhow!("Missing revision tabs"))?;
    assert!(revision_tabs.contains(">Overview</a>"));
    assert!(
        matches!((revision_tabs.find("?tab=changes"), revision_tabs.find("?tab=revisions")),
        (Some(changes), Some(checks)) if checks < changes)
    );
    assert!(large_revision.contains("Download patch"));
    for (query, full) in [("", true), ("?comparison=previous", false)] {
        let download = web::router(db.clone(), vec!["127.0.0.1:8401".into()], None)
            .oneshot(
                Request::builder()
                    .uri(format!("/revisions/{second}/patch{query}"))
                    .header("host", "127.0.0.1:8401")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(download.status(), StatusCode::OK);
        assert_eq!(
            download.headers()["content-disposition"],
            "attachment; filename=revision-2.patch"
        );
        let patch = to_bytes(download.into_body(), usize::MAX).await?;
        assert!(patch.len() > 512 * 1024);
        let patch = std::str::from_utf8(&patch)?;
        assert!(patch.contains("+++ b/package-lock.json"));
        assert_eq!(patch.contains("+proposed constraint"), full);
        assert_eq!(patch.contains("-first\n"), !full);
    }
    assert!(matches!(poll(first).await, Err(Error::Conflict(_))));
    git(&root, &["switch", "main"])?;
    db.run(move |conn| {
        // Simulate agents fixing their earlier findings, with one advisory left on the new head.
        conn.execute(
            "UPDATE checks SET status = 'passed', findings_json = NULL
            WHERE revision_id = ?1 AND status IN ('failed', 'duplicate')",
            [second],
        )?;
        let current = checks::list(conn, store::RunOwner::Revision(second))?;
        assert!(current.iter().all(|check| check.status == Status::Passed));
        assert!(
            current
                .iter()
                .flat_map(|check| &check.findings)
                .all(|finding| !finding.disposition.needs_action())
        );
        let history = checks::list(conn, store::RunOwner::Revision(first))?;
        assert!(
            history
                .iter()
                .flat_map(|check| &check.findings)
                .any(|finding| finding.disposition.needs_action())
        );
        revisions::decide(
            conn,
            second,
            Decision::Approved { feedback: None },
            "Reviewer",
        )
    })
    .await?;
    assert_eq!(
        poll(second).await?.decision,
        Decision::Approved { feedback: None }
    );
    db.run(move |conn| store::cancel(conn, plan, "Reviewer", "Cancelled"))
        .await?;
    assert!(matches!(poll(second).await, Err(Error::Conflict(_))));
    Ok(())
}

#[test]
fn revision_submission_requires_structured_checks() {
    use crate::revisions::Submission;
    for (checks, accepted) in [
        (serde_json::json!(["cargo test: passed"]), false),
        (serde_json::json!([{"name": "cargo test"}]), false),
        (
            serde_json::json!([{"name": "cargo test", "status": "success"}]),
            false,
        ),
        (
            serde_json::json!([{"name": "cargo test", "status": "passed"}]),
            true,
        ),
        (
            serde_json::json!([{"name": "integration", "status": "skipped", "details": "Runner unavailable"}]),
            true,
        ),
    ] {
        let payload = serde_json::json!({
            "ticket_id": "ticket-1",
            "plan_version_id": 1,
            "worktree_root": "/work/agents",
            "head_sha": "eccb6f3a681d0f9f09a90e9422d0b77c4122c028",
            "target_ref": "refs/heads/main",
            "idempotency_key": "first",
            "agent_model": "test/model",
            "checks": checks,
        });
        assert_eq!(
            serde_json::from_value::<Submission>(payload).is_ok(),
            accepted,
            "{checks}"
        );
    }
}

#[tokio::test]
async fn factory_persists_implementation_continuations_and_yields_to_code_review()
-> anyhow::Result<()> {
    use crate::implementation::{Action, Event, Report, report};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plans.db");
    let version = Store::open(path.clone())?
        .run(|conn| {
            let plan = submit(conn, submission("first", None, "Finish implementation"))?;
            let input = |event| Report {
                ticket_id: plan.ticket_id.clone(),
                plan_version_id: Some(plan.version),
                worktree_root: plan.workspace.root.clone(),
                event,
            };
            let ended = || {
                input(Event::TurnEnded {
                    progress: "a".repeat(64),
                })
            };
            assert!(matches!(report(conn, ended()), Err(Error::Conflict(_))));
            store::decide(
                conn,
                plan.version,
                Decision::Approved { feedback: None },
                "Reviewer",
            )?;
            let mut wrong_tree = ended();
            wrong_tree.worktree_root.push_str("/other");
            assert!(matches!(report(conn, wrong_tree), Err(Error::Conflict(_))));
            assert_eq!(report(conn, ended())?, Action::Continue { attempt: 1 });
            assert_eq!(report(conn, ended())?, Action::Continue { attempt: 2 });
            Ok(plan.version)
        })
        .await?;
    let db = Store::open(path)?;
    db.run(move |conn| {
        let input = |event| Report {
            ticket_id: "ticket-1".into(), plan_version_id: Some(version),
            worktree_root: "/work/agents".into(), event,
        };
        let changed = || input(Event::TurnEnded { progress: "b".repeat(64) });
        assert_eq!(report(conn, changed())?, Action::Continue { attempt: 3 });
        assert_eq!(report(conn, changed())?, Action::Continue { attempt: 4 });
        assert!(matches!(report(conn, changed())?, Action::Paused { .. }));
        let explicit = Action::Paused { reason: "Requires a scope decision".into() };
        assert_eq!(report(conn, input(Event::Blocked { reason: "Requires a scope decision".into() }))?, explicit);
        assert_eq!(report(conn, changed())?, explicit);
        assert_eq!(report(conn, input(Event::Resume))?, Action::Continue { attempt: 0 });
        assert_eq!(report(conn, changed())?, Action::Continue { attempt: 1 });
        conn.execute("INSERT INTO changes (id, ticket_id) VALUES (1, 'ticket-1')", [])?;
        conn.execute("INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key, target_branch, target_sha, base_sha, head_sha) VALUES (1, 1, ?1, 'first-revision', 'main', 'target', 'base', 'head')", [version])?;
        assert_eq!(report(conn, changed())?, Action::ReviewRevision { revision_id: 1 });
        submit(conn, submission("new", Some(version), "Supersede plan"))?;
        assert!(matches!(report(conn, changed()), Err(Error::Conflict(_))));
        Ok(())
    }).await?;
    let app = crate::mcp::http_router(db, "http://127.0.0.1:8401".into());
    for (host, origin) in [
        ("external.test:8402", None),
        ("127.0.0.1:8402", Some("http://external.test")),
    ] {
        let mut request = Request::post("/implementation")
            .header("host", host)
            .header("content-type", "application/json");
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        let response = app.clone().oneshot(request.body(Body::from(serde_json::json!({
            "ticket_id": "ticket-1", "plan_version_id": version, "worktree_root": "/work/agents",
            "event": "turn_ended", "progress": "a".repeat(64)
        }).to_string()))?).await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    Ok(())
}

#[tokio::test]
async fn web_adoption_form_validates_url_and_origin() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("factory.db"))?;
    let app = web::router(db, vec!["localhost".into()], None);
    for (path, expected) in [
        ("/", "Adopt GitHub PR"),
        ("/adopt", "GitHub pull request URL"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header("host", "localhost")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            String::from_utf8(to_bytes(response.into_body(), 262_144).await?.to_vec())?
                .contains(expected)
        );
    }
    for (origin, expected) in [
        ("http://different-host", StatusCode::FORBIDDEN),
        ("http://localhost", StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/adopt")
                    .header("host", "localhost")
                    .header("origin", origin)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(
                        "pr_url=https%3A%2F%2Fexample.com%2Fowner%2Frepo%2Fpull%2F1",
                    ))?,
            )
            .await?;
        assert_eq!(response.status(), expected);
        if expected == StatusCode::UNPROCESSABLE_ENTITY {
            let html = String::from_utf8(to_bytes(response.into_body(), 262_144).await?.to_vec())?;
            assert!(html.contains("Use a GitHub pull request URL"));
            assert!(html.contains("https://example.com/owner/repo/pull/1"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn adopt_and_review_a_pinned_pr_without_a_plan() -> anyhow::Result<()> {
    use crate::{
        adoption, agent_config::FactoryConfig, check_worker, git::RequesterWorktree::SubmittedRoot,
        revisions,
    };
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let db = Store::open(root.join("factory.db"))?;
    git(&root, &["init", "-b", "main"])?;
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/Example/Repo.git",
        ],
    )?;
    git(&root, &["commit", "--allow-empty", "-m", "target"])?;
    let target = git(&root, &["rev-parse", "HEAD"])?;
    std::fs::write(root.join("file.txt"), "feature\n")?;
    git(&root, &["add", "file.txt"])?;
    git(&root, &["commit", "-m", "feature"])?;
    let head = git(&root, &["rev-parse", "HEAD"])?;
    let pr_ref = "refs/software-factory/pulls/7/head";
    git(&root, &["update-ref", pr_ref, &head])?;
    let pi = root.join("fake-pi");
    std::fs::write(
        &pi,
        r#"#!/bin/sh
IFS= read -r model || exit 1
printf '%s\n' '{"type":"response","id":"model","success":true}'
IFS= read -r input || exit 1
case "$input" in *'\"review_kind\":\"adopted_pr\"'*) ;; *) exit 1 ;; esac
case "$input" in *'\"plan_version\"'*|*'\"plan\"'*|*'builtin:plan-alignment'*) exit 1 ;; esac
case "$input" in *'\"peer_reviews\"'*) ;; *) exit 1 ;; esac
[ "$(cat file.txt)" = feature ] || exit 1
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"{\"summary\":\"Reviewed the adopted patch.\",\"findings\":[]}"}]}}'
printf '%s\n' '{"type":"agent_settled","aborted":false}'
IFS= read -r end || exit 0
"#,
    )?;
    std::fs::set_permissions(&pi, std::fs::Permissions::from_mode(0o700))?;
    let config_file = root.join("factory.toml");
    std::fs::write(
        &config_file,
        format!("pi = {pi:?}\npi_agent_dir = {root:?}\nreview_model = \"fixture/review\"\n"),
    )?;
    let config = FactoryConfig::discover(Some(&config_file), None)?
        .agents
        .ok_or_else(|| anyhow::anyhow!("missing runner"))?;
    let submit_config = config.clone();
    let expected_head = head.clone();
    let (first_id, next) = db.run(move |conn| {
        let input = |ticket: &str, head: &str, expected_revision: Option<i64>, key: &str| adoption::Submission {
            ticket_id: ticket.into(),
            worktree_root: root.to_string_lossy().into_owned(),
            head_sha: head.into(), source_branch: Some("feature/publish".into()), target_sha: target.clone(), target_branch: "release/pr-checks".into(),
            expected_revision, idempotency_key: key.into(),
            source: adoption::Source {
                pr_url: "https://github.com/Example/Repo/pull/7".into(), title: "Add the feature".into(),
                author_login: None,
                kaneo: store::Kaneo { ticket_key: Some("ENG-7".into()), url: Some("https://kaneo.example/task/7".into()), ..Default::default() },
                summary: "Adds a feature. [Open question](https://github.com/example/repo/pull/7#issuecomment-1). <example>".into(),
            },
        };
        assert!(matches!(adoption::submit(conn, input("ticket-1", &target, None, "wrong-head"), SubmittedRoot, None), Err(Error::Conflict(_))));
        let first = adoption::submit(conn, input("ticket-1", &head, None, "first"), SubmittedRoot, None)?;
        assert_eq!(first.plan_version_id, None);
        assert_eq!(first.adoption.as_ref().and_then(|source| source.author_login.as_deref()), None);
        adoption::backfill_author(conn, first.revision_id, "octocat")?;
        adoption::backfill_author(conn, first.revision_id, "different-user")?;
        assert_eq!(revisions::status(conn, first.revision_id)?.adoption.and_then(|source| source.author_login).as_deref(), Some("octocat"));
        assert_eq!(first.target_ref, "refs/heads/release/pr-checks");
        let mut wrong_source = input("ticket-1", &head, None, "first");
        wrong_source.source_branch = Some("different-branch".into());
        assert!(matches!(adoption::submit(conn, wrong_source, SubmittedRoot, None), Err(Error::Conflict(_))));
        assert!(matches!(store::latest(conn, "ticket-1"), Err(Error::NotFound)));
        assert!(matches!(submit(conn, submission("plan", None, "Plan")), Err(Error::Conflict(_))));
        assert_eq!(adoption::submit(conn, input("ticket-1", &head, None, "first"), SubmittedRoot, None)?.revision_id, first.revision_id);
        assert!(matches!(adoption::submit(conn, input("ticket-2", &head, None, "other"), SubmittedRoot, None), Err(Error::Conflict(_))));
        let mut next = input("ticket-1", &head, Some(first.revision_id), "second");
        next.source.author_login = Some("octocat".into());
        Ok((first.revision_id, next))
    }).await?;
    let app = web::router(
        db.clone(),
        vec!["localhost".into()],
        Some("Reviewer".into()),
    );
    let get = |path: String| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", "localhost")
                .body(Body::empty())
                .unwrap(),
        )
    };
    let response = get("/command-room".into()).await?;
    let html = String::from_utf8(to_bytes(response.into_body(), 262_144).await?.to_vec())?;
    assert!(html.contains("The current revision is waiting for a review decision."));
    let preview = get(format!("/command-room/review/revisions/{first_id}")).await?;
    assert_eq!(preview.status(), StatusCode::OK);
    let preview = to_bytes(preview.into_body(), 262_144).await?;
    assert!(std::str::from_utf8(&preview)?.contains("diff-file"));
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/command-room/review/revisions/{first_id}"))
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("accept", "text/plain")
                .body(Body::from("decision=changes&feedback="))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let reviewed = revisions::wait(&db, "ticket-1".into(), first_id, None, Duration::ZERO).await?;
    assert_eq!(
        reviewed.decision,
        Decision::ChangesRequested {
            feedback: String::new()
        }
    );
    let response = get(format!("/revisions/{first_id}")).await?;
    let html = String::from_utf8(to_bytes(response.into_body(), 262_144).await?.to_vec())?;
    assert!(html.contains("Changes requested"));
    assert!(!html.contains("reviewer-feedback"));
    let response = get("/command-room".into()).await?;
    let html = String::from_utf8(to_bytes(response.into_body(), 262_144).await?.to_vec())?;
    assert!(html.contains("Nothing needs your attention right now."));
    let id = db
        .run(move |conn| {
            let worktree = next.worktree_root.clone();
            let latest = adoption::submit(conn, next, SubmittedRoot, Some(&submit_config))?;
            let owner = store::RunOwner::Revision(latest.revision_id);
            assert_eq!(latest.checks.len(), 4);
            assert!(
                latest
                    .checks
                    .iter()
                    .all(|check| check.name != "builtin:plan-alignment"
                        && check.status == Status::Queued)
            );
            check_worker::enqueue(conn, &submit_config, owner, &worktree)?;
            assert_eq!(
                checks::list(conn, store::RunOwner::Revision(latest.revision_id))?.len(),
                4
            );
            assert!(matches!(
                revisions::decide(
                    conn,
                    first_id,
                    Decision::Approved { feedback: None },
                    "Reviewer"
                ),
                Err(Error::Conflict(_))
            ));
            assert!(revisions::get(conn, latest.revision_id)?.can_decide(latest.revision_id));
            Ok(latest.revision_id)
        })
        .await?;
    for (path, expected) in [
        ("/".into(), "<summary>Adopted PRs</summary>"),
        (format!("/revisions/{id}"), "Copy GitHub summary"),
        (format!("/revisions/{id}?tab=plan"), "Checks in progress"),
        (
            format!("/revisions/{id}?tab=changes&comparison=all"),
            "file.txt",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&path)
                    .header("host", "localhost")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = String::from_utf8(to_bytes(response.into_body(), 262_144).await?.to_vec())?;
        assert!(body.contains(expected), "{path}");
        assert!(
            body.contains(r#"</a><a class="pull-request-link" href="https://github.com/"#),
            "{path}"
        );
        assert!(!body.contains("/reviews/"));
        assert!(!body.contains(">Plan</a>"));
        assert!(!body.contains("Copy as markdown"));
        if path == "/" {
            assert!(
                body.contains("class=\"review-details directory-group directory-adopted\" open>")
            );
            assert!(body.contains(">1 adopted PR</p>"));
            assert!(!body.contains("Adopted from GitHub"));
            assert!(!body.contains("aria-label=\"Plan review\""));
            assert!(!body.contains("active tickets"));
            assert!(body.contains("class=\"status-pill\" data-state=\"pending\">Checking</span>"));
        } else {
            assert!(body.contains(&expected_head));
            assert!(body.contains("Sync PR"));
            assert!(body.contains("placeholder=\"Optional feedback\""));
            assert!(
                body.contains("PR on GitHub</a><span class=\"review-meta\">(by octocat)</span>")
            );
            assert!(body.contains("<code>feature/publish</code>"));
            assert!(
                body.contains(
                    "<code title=\"refs/heads/release/pr-checks\">release/pr-checks</code>"
                )
            );
            assert!(!body.contains("View traceability image"));
            assert!(body.contains("https://kaneo.example/task/7"));
            assert!(body.contains("&lt;example&gt;"));
        }
    }
    let worker = tokio::spawn(check_worker::work(db.clone(), config));
    let completed = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let checks = db
                .run(move |conn| Ok(checks::list(conn, store::RunOwner::Revision(id))?))
                .await?;
            if checks.iter().all(|check| !check.status.pending()) {
                break Ok::<_, Error>(checks);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    worker.abort();
    for check in completed?? {
        assert_eq!(check.status, Status::Passed, "{check:?}");
        let expected = if check.name == crate::agent_config::DUPLICATE_REVIEW {
            "Duplicate findings flagged: 0."
        } else {
            "Reviewed the adopted patch."
        };
        assert_eq!(check.details.as_deref(), Some(expected));
    }
    let image = format!("/revisions/{id}/traceability.png");
    assert_eq!(get(image.clone()).await?.status(), StatusCode::CONFLICT);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/revisions/{id}/approve"))
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "feedback=++The+patch+matches+the+scope++&group-1=yes",
                ))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let reviewed =
        revisions::wait(&db, "ticket-1".into(), id, None, std::time::Duration::ZERO).await?;
    assert_eq!(
        reviewed.decision,
        Decision::approve("The patch matches the scope")?
    );
    assert_eq!(reviewed.head_sha, expected_head);
    let response = get(format!("/revisions/{id}")).await?;
    let html = String::from_utf8(to_bytes(response.into_body(), 262_144).await?.to_vec())?;
    assert!(html.contains("View traceability image") && html.contains("Download PNG"));
    assert!(html.contains("The patch matches the scope"));
    assert!(html.contains("No findings for this review."));
    assert!(!html.contains("class=\"check-rows\""));
    let (_, export) = html.split_once("id=\"github-checks\"").unwrap();
    let (export, _) = export.split_once("</textarea>").unwrap();
    assert!(export.contains(&format!("Reviewed commit: `{expected_head}`")));
    assert!(export.contains("| Check | Result | Findings | Follow-ups |"));
    assert!(export.contains("| Passed | 0 | 0 |"));
    assert!(!export.contains("Reviewed the adopted patch."));
    assert!(!html.contains("Copy Pi review prompt"));
    db.run(move |conn| {
        let findings = serde_json::json!([{
            "severity": "medium",
            "title": "Check the feature",
            "evidence": "Repro: <example>",
            "path": "file.txt",
            "line": 1,
        }]);
        conn.execute(
            "UPDATE checks SET findings_json = ?1 WHERE id = (SELECT min(id) FROM checks WHERE revision_id = ?2)",
            rusqlite::params![findings.to_string(), id],
        )?;
        Ok(())
    }).await?;
    let response = get(format!("/revisions/{id}")).await?;
    let html = String::from_utf8(to_bytes(response.into_body(), 262_144).await?.to_vec())?;
    assert!(html.contains("data-copy=\"github-review-prompt\">Copy Pi review prompt"));
    let (_, prompt) = html.split_once("id=\"github-review-prompt\"").unwrap();
    let (prompt, _) = prompt.split_once("</textarea>").unwrap();
    assert!(prompt.contains("https://github.com/example/repo/pull/7"));
    assert!(prompt.contains(&expected_head));
    assert!(prompt.contains("file.txt"));
    assert!(prompt.contains("Repro: &lt;example&gt;"));
    assert!(prompt.contains("until I explicitly approve"));
    assert!(prompt.contains("event REQUEST_CHANGES"));
    assert!(prompt.contains("Do not submit a Comment (COMMENT) review"));
    for (path, disposition) in [
        (image, "inline"),
        (
            format!("/revisions/{id}/traceability-download"),
            "attachment",
        ),
    ] {
        let response = get(path).await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "image/png");
        assert_eq!(
            response.headers()["content-disposition"],
            format!("{disposition}; filename=\"factory-traceability.png\"")
        );
        assert!(
            to_bytes(response.into_body(), 1_000_000)
                .await?
                .starts_with(b"\x89PNG\r\n\x1a\n")
        );
    }
    Ok(())
}

#[tokio::test]
async fn adoption_migration_keeps_revision_checks_and_provenance() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("v12.db");
    let legacy = rusqlite::Connection::open(&path)?;
    for migration in [
        include_str!("migrations/schema.sql"),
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
    ] {
        legacy.execute_batch(migration)?;
    }
    legacy.execute_batch("INSERT INTO tickets (id, repo, root) VALUES ('ticket', '/repo', '/repo');
        INSERT INTO versions (id, ticket_id, number, plan, idempotency_key) VALUES (10, 'ticket', 1, 'Plan', 'plan');
        INSERT INTO changes (id, ticket_id) VALUES (20, 'ticket');
        INSERT INTO revisions (id, change_id, number, plan_version_id, idempotency_key, target_branch, target_sha, base_sha, head_sha)
        VALUES (42, 20, 1, 10, 'revision', 'main', 'target', 'base', 'head');
        INSERT INTO checks (revision_id, kind, name, status) VALUES (42, 'submitted', 'Test', 'passed');
        INSERT INTO run_provenance (revision_id, agent_name, agent_version) VALUES (42, 'Pi', '1');")?;
    drop(legacy);
    Store::open(path)?
        .run(|conn| {
            let revision = crate::revisions::get(conn, 42)?;
            assert_eq!(revision.plan.ok_or(Error::NotFound)?.version, 10);
            assert_eq!(revision.run.agent.ok_or(Error::NotFound)?.name, "Pi");
            assert_eq!(
                crate::checks::list(conn, store::RunOwner::Revision(42))?.len(),
                1
            );
            Ok(())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn completed_directory_requires_publication_of_current_approved_revision()
-> anyhow::Result<()> {
    use crate::{
        publication_reports,
        revisions::{Publication, record_publication},
    };
    use std::{fs, os::unix::fs::PermissionsExt};

    const HEAD: &str = "56f741d36a97bb614ac483a171df5202b3cfa3ec";
    const PR: &str = "https://github.com/example/agents/pull/42";
    let input = |pr_url: &str, head_sha: &str| Publication {
        revision_id: 1,
        pr_url: pr_url.into(),
        head_sha: head_sha.into(),
    };
    let dir = tempfile::tempdir()?;
    let pi = dir.path().join("pi");
    fs::write(
        &pi,
        r##"#!/bin/sh
case "$*" in *'short retrospective'*'--no-tools'*) ;; *) exit 1 ;; esac
[ -z "$(ls -A)" ] || exit 1
IFS= read -r model || exit 1
case "$model" in *'"modelId":"report"'*) ;; *) exit 1 ;; esac
printf '%s\n' '{"type":"response","id":"model","success":true}'
IFS= read -r prompt || exit 1
case "$prompt" in *'final_verification'*'Exact-head smoke passed'*'human_interventions'*'plan_submissions'*'review_evidence'*'Break retry loop before publication'*) ;; *) exit 1 ;; esac
case "$prompt" in *'github.com'*|*'ticket-1'*|*'Reviewer'*|*'private.rs'*|*'FULL_PLAN_BODY'*) exit 1 ;; esac
printf '%s\n' '{"type":"response","id":"review","success":true,"data":{"disposition":"started"}}'
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"{\"summary\":\"Review found a retry loop.\",\"learned\":\"The code r1 check found an unbounded retry.\",\"improve\":\"Add a retry-cap test before review.\"}"}]}}'
printf '%s\n' '{"type":"agent_settled","aborted":false}'
IFS= read -r end || exit 0
"##,
    )?;
    fs::set_permissions(&pi, fs::Permissions::from_mode(0o700))?;
    let file = dir.path().join("factory.toml");
    fs::write(
        &file,
        format!(
            "pi = {:?}\npi_agent_dir = {:?}\nreview_model = 'fixture/report'\n",
            pi,
            dir.path()
        ),
    )?;
    let config = crate::agent_config::FactoryConfig::discover(Some(&file), None)?
        .agents
        .ok_or_else(|| anyhow::anyhow!("missing fixture config"))?;
    let profile = config.publication_report.clone();
    let db = Store::open(dir.path().join("reviews.db"))?;
    let plan_version = db.run(move |conn| {
        let plan = submit(conn, submission("first", None, "FULL_PLAN_BODY"))?;
        let complete = |conn: &rusqlite::Connection| -> Result<bool, Error> {
            Ok(store::directory(conn)?[0].completed)
        };
        store::decide(conn, plan.version, Decision::Approved { feedback: None }, "Reviewer")?;
        assert!(!complete(conn)?);
        conn.execute("INSERT INTO changes (id,ticket_id) VALUES (1,?1)", [&plan.ticket_id])?;
        conn.execute("INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key, target_branch, target_sha, base_sha, head_sha) VALUES (1,1,?1,'one','main','t','b',?2)", (plan.version, HEAD))?;
        assert!(matches!(record_publication(conn, input(PR, HEAD), None), Err(Error::Conflict(_))));
        conn.execute("UPDATE revisions SET state='approved', reviewed_by='Reviewer', decided_at=CURRENT_TIMESTAMP WHERE id=1", [])?;
        assert!(!complete(conn)?);
        for (plan_id, rev_id) in [(Some(plan.version), None), (None, Some(1_i64))] {
            conn.execute("INSERT INTO checks (plan_version_id,revision_id,kind,name,status,profile_json,git_dir,adr_paths_json) VALUES (?1,?2,'agent','review','failed','{}','repo','[]')", (plan_id, rev_id))?;
        }
        conn.execute("UPDATE checks SET findings_json = ?1 WHERE revision_id = 1", [r#"[{"title":"Break retry loop before publication","evidence":"Transient failures retry indefinitely.","severity":"high","path":"private.rs"}]"#])?;
        conn.execute("UPDATE revisions SET verification_json = ?1 WHERE id = 1", [r#"{"note":"Exact-head smoke passed"}"#])?;
        for invalid in [input("https://example.test/", HEAD), input("https://github.com/example/other/pull/42", HEAD), input(PR, &"0".repeat(40))] {
            assert!(record_publication(conn, invalid, None).is_err());
        }
        assert!(publication_reports::list(conn, None)?.is_empty());
        assert_eq!(record_publication(conn, input(PR, HEAD), Some(&profile))?, PR);
        assert_eq!(record_publication(conn, input(PR, HEAD), None)?, PR);
        let published = crate::revisions::status(conn, 1)?.publication.unwrap();
        assert_eq!(published.revision_id, 1);
        assert_eq!(published.pr_url, PR);
        assert_eq!(published.head_sha, HEAD);
        assert!(record_publication(conn, input("https://github.com/example/agents/pull/43", HEAD), None).is_err());
        assert!(complete(conn)?);
        let reports = publication_reports::list(conn, None)?;
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].status, "queued");
        assert_eq!(reports[0].metrics.plan_submissions, 1);
        assert_eq!(reports[0].metrics.code_revisions, 0);
        assert_eq!(reports[0].metrics.human_approvals, 2);
        assert_eq!(reports[0].metrics.human_interventions, 2);
        assert!(!reports[0].metrics.elapsed_from_first_submission);
        assert_eq!(checks::list(conn, store::RunOwner::Revision(1))?[0].status, Status::Failed);
        Ok(plan.version)
    }).await?;
    let worker = tokio::spawn(crate::check_worker::work(db.clone(), config));
    let report = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let reports = db.run(|conn| publication_reports::list(conn, None)).await?;
            if let Some(report) = reports
                .into_iter()
                .find(|report| matches!(report.status.as_str(), "passed" | "errored"))
            {
                break Ok::<_, Error>(report);
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await??;
    worker.abort();
    assert_eq!(report.status, "passed", "{:?}", report.error);
    assert_eq!(
        report.report.as_deref(),
        Some(
            "What happened\nReview found a retry loop.\n\nWhat we learned\nThe code r1 check found an unbounded retry.\n\nWhat to improve\nAdd a retry-cap test before review."
        )
    );
    let app = web::router(db.clone(), vec!["localhost".into()], None);
    for path in [
        "/".into(),
        format!("/reviews/{plan_version}"),
        "/revisions/1".into(),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get(&path)
                    .header("host", "localhost")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = String::from_utf8(to_bytes(response.into_body(), usize::MAX).await?.to_vec())?;
        if path == "/" {
            assert!(body.contains("1 completed ticket"));
            assert!(body.contains(r#"href="/revisions/1?tab=retro">Retro</a>"#));
        }
        assert!(
            body.contains(&format!(
                r#"</a><a class="pull-request-link" href="{PR}">PR on GitHub</a>"#
            )),
            "{path}"
        );
    }
    for (status, label, expected) in [
        ("passed", "Ready", "Add a retry-cap test before review."),
        ("queued", "Queued", "The summary is waiting for an agent."),
        ("running", "Running", "An agent is writing the summary."),
        ("skipped", "Skipped", "The summary was skipped."),
        ("errored", "Failed", "The summary could not be generated."),
    ] {
        if status != "passed" {
            db.run(move |conn| {
                conn.execute(
                    "UPDATE publication_reports SET status = ?1, report = NULL",
                    [status],
                )?;
                Ok(())
            })
            .await?;
        }
        let response = app
            .clone()
            .oneshot(
                Request::get("/revisions/1?tab=retro")
                    .header("host", "localhost")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = String::from_utf8(to_bytes(response.into_body(), usize::MAX).await?.to_vec())?;
        assert!(body.contains(r#"href="/revisions/1?tab=retro" aria-current="page">Retro</a>"#));
        assert!(body.contains(&format!(">{label}</span>")), "{status}");
        assert!(body.contains(expected), "{status}");
        if status == "passed" {
            assert!(body.contains("<h3>What we learned</h3>"));
            assert!(body.contains("<h3>What to improve</h3>"));
        }
        assert!(body.contains("<dt>Code rework rounds</dt><dd>0</dd>"));
        assert!(body.contains("<dt>Human approvals</dt><dd>2</dd>"));
        assert_eq!(
            body.contains("Refresh status"),
            matches!(status, "queued" | "running")
        );
    }
    db.run(move |conn| {
        conn.execute("INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key, target_branch, target_sha, base_sha, head_sha) VALUES (1,2,?1,'two','main','t','b','h2')", [plan_version])?;
        assert!(!store::directory(conn)?[0].completed);
        let published = crate::revisions::status(conn, 2)?.publication.unwrap();
        assert_eq!(published.revision_id, 1);
        assert_eq!(published.pr_url, PR);
        assert!(matches!(record_publication(conn, input(PR, HEAD), None), Err(Error::Conflict(_))));
        Ok(())
    }).await?;
    let response = app
        .oneshot(
            Request::get("/revisions/2?tab=retro")
                .header("host", "localhost")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = String::from_utf8(to_bytes(response.into_body(), usize::MAX).await?.to_vec())?;
    assert!(!body.contains(">Retro</a>"));
    assert!(!body.contains("Workflow metrics"));
    Ok(())
}

#[tokio::test]
async fn plan_attachments_follow_the_exact_version_and_show_above_feedback() -> anyhow::Result<()> {
    use crate::attachments::{ImageType, Input};

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a0yQAAAAASUVORK5CYII=";
    const PLAN: &str = "# Plan\n\n![Remote image](https://example.test/hidden.png)\n\n![Local image](/reviews/1/attachments/0)";
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("plans.db"))?;
    let ids = db
        .run(|conn| {
            let appendix = |content: &str| Input::Markdown {
                name: "Notes.md".into(),
                content: content.into(),
            };
            let original = || {
                let mut input = submission("original", None, PLAN);
                input.attachments = Some(vec![
                    Input::Image {
                        name: "Mockup.png".into(),
                        media_type: ImageType::Png,
                        base64: PNG.into(),
                    },
                    appendix("## Accessibility\n\n<script>alert(1)</script>"),
                    Input::Link {
                        name: "Design spec".into(),
                        url: "https://example.test/spec".into(),
                    },
                ]);
                input
            };
            let first = submit(conn, original())?;
            assert_eq!(submit(conn, original())?.version, first.version);
            assert_eq!(first.attachments.len(), 3);
            assert!(
                !serde_json::to_string(&first)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?
                    .contains(PNG)
            );
            let mut changed_retry = original();
            changed_retry.attachments = Some(vec![appendix("A different file")]);
            assert!(matches!(
                submit(conn, changed_retry),
                Err(Error::Conflict(_))
            ));
            store::decide(
                conn,
                first.version,
                Decision::request_changes("Please add keyboard coverage.")?,
                "Reviewer",
            )?;
            assert!(matches!(
                crate::comments::add(conn, store::RunOwner::Plan(first.version), "pi", " "),
                Err(Error::Invalid(_))
            ));
            assert!(matches!(
                crate::comments::add(conn, store::RunOwner::Plan(i64::MAX), "pi", "note"),
                Err(Error::NotFound)
            ));
            let note = crate::comments::add(
                conn,
                store::RunOwner::Plan(first.version),
                "pi",
                "**Plan-only note**",
            )?;
            assert_eq!(
                crate::comments::list(conn, store::RunOwner::Plan(first.version))?[0].id,
                note
            );
            let newer = crate::comments::add(
                conn,
                store::RunOwner::Plan(first.version),
                "pi",
                "Latest plan note",
            )?;
            conn.execute(
                "UPDATE plan_comments SET created_at = '2026-01-01 10:00:00' WHERE id = ?1",
                [note],
            )?;
            conn.execute(
                "UPDATE versions SET decided_at = '2026-01-01 11:00:00' WHERE id = ?1",
                [first.version],
            )?;
            conn.execute(
                "UPDATE plan_comments SET created_at = '2026-01-01 12:00:00' WHERE id = ?1",
                [newer],
            )?;
            assert!(matches!(
                store::get(conn, first.version)?.decision,
                Decision::ChangesRequested { .. }
            ));
            let second = submit(conn, submission("inherit", Some(first.version), PLAN))?;
            assert_eq!(second.attachments, first.attachments);
            let mut revision = submission("change-attachments", Some(second.version), PLAN);
            revision.attachments = Some(vec![
                appendix("## Updated"),
                Input::Link {
                    name: "Demo".into(),
                    url: "https://example.test/demo".into(),
                },
            ]);
            let third = submit(conn, revision)?;
            let mut clear = submission("clear", Some(third.version), PLAN);
            clear.attachments = Some(vec![]);
            let fourth = submit(conn, clear)?;
            assert!(fourth.attachments.is_empty());
            assert_eq!(
                submit(conn, submission("inherit", Some(first.version), PLAN))?.version,
                second.version
            );
            Ok([first.version, second.version, third.version, fourth.version])
        })
        .await?;
    let app = web::router(db, vec!["localhost:8401".into()], None);
    let get = |path: String| {
        let app = app.clone();
        async move {
            Ok::<_, anyhow::Error>(
                app.oneshot(
                    Request::get(path)
                        .header("host", "localhost:8401")
                        .body(Body::empty())?,
                )
                .await?,
            )
        }
    };
    let overview = get(format!("/reviews/{}", ids[0])).await?;
    assert!(
        overview.headers()["content-security-policy"]
            .to_str()?
            .contains("img-src 'self' data:")
    );
    let body = String::from_utf8(to_bytes(overview.into_body(), 262_144).await?.to_vec())?;
    assert!(
        body.find("plan-document")
            .zip(body.find("plan-attachments-heading"))
            .is_some_and(|(plan, files)| plan < files)
    );
    assert!(
        body.find("plan-attachments-heading")
            .zip(body.find("reviewer-feedback"))
            .is_some_and(|(files, feedback)| files < feedback)
    );
    let newest = body.find("<p>Latest plan note</p>").unwrap();
    let feedback = body.find("id=\"reviewer-feedback\"").unwrap();
    let oldest = body.find("<strong>Plan-only note</strong>").unwrap();
    assert!(newest < feedback && feedback < oldest);
    let next = get(format!("/reviews/{}", ids[1])).await?;
    assert!(
        !String::from_utf8(to_bytes(next.into_body(), 262_144).await?.to_vec())?
            .contains("Plan-only note")
    );
    assert!(body.contains("<h2 id=\"plan-attachments-heading\">Links</h2>"));
    assert_eq!(body.matches("class=\"plan-attachment-link\"").count(), 3);
    assert_eq!(body.matches("<img ").count(), 1);
    assert!(!body.contains("hidden.png"));
    assert!(body.contains("<h2>Accessibility</h2>"));
    assert!(body.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(body.contains("href=\"https://example.test/spec\""));
    for id in &ids[..2] {
        let image = get(format!("/reviews/{id}/attachments/0")).await?;
        assert_eq!(image.status(), StatusCode::OK);
        assert_eq!(image.headers()["content-type"], "image/png");
        assert_eq!(image.headers()["x-content-type-options"], "nosniff");
        assert!(
            to_bytes(image.into_body(), 262_144)
                .await?
                .starts_with(b"\x89PNG")
        );
        assert_eq!(
            get(format!("/reviews/{id}/attachments/1")).await?.status(),
            StatusCode::NOT_FOUND
        );
    }
    let changes = get(format!("/reviews/{}?tab=changes", ids[2])).await?;
    let body = String::from_utf8(to_bytes(changes.into_body(), 262_144).await?.to_vec())?;
    for expected in [
        "No changes to the plan text.",
        "Link changes",
        "Replaced: </strong>Notes.md",
        "Added: </strong>Demo",
        "Removed: </strong>Mockup.png",
        "Removed: </strong>Design spec",
    ] {
        assert!(body.contains(expected), "{expected}");
    }
    let cleared = get(format!("/reviews/{}", ids[3])).await?;
    assert!(
        !String::from_utf8(to_bytes(cleared.into_body(), 262_144).await?.to_vec())?
            .contains("plan-attachments-heading")
    );
    Ok(())
}

#[test]
fn attachment_validation_limits_file_sizes_and_rejects_unsafe_inputs() {
    use crate::attachments::{ImageType, Input, validate};
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let link = |name: &str, url: &str| Input::Link {
        name: name.into(),
        url: url.into(),
    };
    let image = |name: &str, bytes: &[u8]| Input::Image {
        name: name.into(),
        media_type: ImageType::Png,
        base64: STANDARD.encode(bytes),
    };
    let markdown = |bytes| Input::Markdown {
        name: "Notes.md".into(),
        content: "x".repeat(bytes),
    };
    for invalid in [
        vec![link("Spec", "javascript:alert(1)")],
        vec![link("Spec", "https://user@example.test")],
        vec![link("Spec\nother", "https://example.test")],
        vec![
            link("Spec", "https://example.test"),
            link(" Spec ", "https://example.test/alt"),
        ],
        vec![image("Script.png", b"<svg></svg>")],
        vec![markdown(65_537)],
        (0..11)
            .map(|i| link(&i.to_string(), "https://example.test"))
            .collect(),
    ] {
        assert!(matches!(validate(invalid), Err(Error::Invalid(_))));
    }
    let mut bytes = vec![0; 25 * 1024 * 1024];
    bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    assert!(validate(vec![image("Large.png", &bytes)]).is_ok());
    assert!(matches!(
        validate(vec![image("Large.png", &bytes), markdown(1)]),
        Err(Error::Invalid(_))
    ));
}

#[tokio::test]
async fn traceability_png_requires_current_approval_for_publication() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("reviews.db"))?;
    db.run(|conn| {
        let plan = submit(conn, submission("first", None, "Internal plan contents"))?;
        store::decide(conn, plan.version, Decision::Approved { feedback: None }, "Plan Reviewer")?;
        conn.execute("INSERT INTO changes (id, ticket_id) VALUES (1, ?1)", [&plan.ticket_id])?;
        conn.execute(
            "INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key,
             target_branch, target_sha, base_sha, head_sha) VALUES (1,1,?1,'one','main','t','b','a1b2c3d4')",
            [plan.version],
        )?;
        Ok(())
    }).await?;
    let host = "127.0.0.1:8401";
    let app = web::router(db.clone(), vec![host.into()], None);
    let request = |path| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", host)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let revision = "/revisions/1/traceability.png";
    assert_eq!(request(revision).await?.status(), StatusCode::CONFLICT);
    assert_eq!(
        request("/tickets/missing/traceability.png").await?.status(),
        StatusCode::NOT_FOUND
    );
    db.run(|conn| {
        conn.execute("UPDATE revisions SET state = 'approved', reviewed_by = 'Code Reviewer', decided_at = CURRENT_TIMESTAMP", [])?;
        Ok(())
    }).await?;
    let mut images = Vec::new();
    for path in [revision, "/tickets/ticket-1/traceability.png"] {
        let response = request(path).await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "image/png");
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = to_bytes(response.into_body(), 1_000_000).await?;
        assert!(body.starts_with(b"\x89PNG\r\n\x1a\n"));
        images.push(body);
    }
    assert_eq!(images[0], images[1]);
    db.run(|conn| {
        submit(conn, submission("replan", Some(1), "Revised direction"))?;
        Ok(())
    })
    .await?;
    assert_eq!(request(revision).await?.status(), StatusCode::CONFLICT);
    Ok(())
}

#[tokio::test]
async fn configurable_workflows_record_only_the_selected_human_gates() -> anyhow::Result<()> {
    use crate::{
        git::RequesterWorktree::SubmittedRoot,
        workflow::{self, Config, Stage},
    };
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("checkout");
    std::fs::create_dir(&root)?;
    let root = root.canonicalize()?;
    git(&root, &["init", "-b", "main"])?;
    git(&root, &["config", "user.name", "Tester"])?;
    git(&root, &["config", "user.email", "tester@example.test"])?;
    git(
        &root,
        &["remote", "add", "origin", "https://github.com/Example/Repo"],
    )?;
    git(&root, &["commit", "--allow-empty", "-m", "Base"])?;
    let base = git(&root, &["rev-parse", "HEAD"])?;
    git(&root, &["switch", "-c", "change"])?;
    let db = Store::open(dir.path().join("workflow.db"))?;
    let config = |stages: &str| {
        Config::load(toml::from_str(&format!(
            r#"
        max_automatic_revisions = 3
        [repositories."github:example/repo"]
        stages = [{stages}]
        max_automatic_revisions = 0
    "#
        ))?)
    };
    assert!(config(r#""approve_plan", "implement""#).is_err());
    assert!(config(r#""agent_review", "implement""#).is_err());
    let root_string = root.to_string_lossy().to_string();
    let saved_root = root_string.clone();
    let saved_base = base.clone();
    db.run(move |conn| {
        let start = |ticket: &str| workflow::Start {
            ticket_id: ticket.into(),
            workspace: store::Workspace {
                root: saved_root.clone(),
                repo: "https://github.com/Example/Repo".into(),
                branch: Some("change".into()),
                commit: Some(saved_base.clone()),
            },
        };
        let no_final =
            config(r#""implement", "agent_review""#).map_err(|_| Error::Invalid("config"))?;
        let with_final =
            config(r#""implement", "approve_revision""#).map_err(|_| Error::Invalid("config"))?;
        let planned = config(r#""plan", "implement", "approve_revision""#)
            .map_err(|_| Error::Invalid("config"))?;
        let planned_run = workflow::start(conn, start("planned"), SubmittedRoot, &planned)?;
        let mut plan = submission("planned", None, "Draft a change");
        plan.ticket_id = "planned".into();
        plan.workspace = start("planned").workspace;
        let plan = submit(conn, plan)?;
        assert_eq!(plan.decision, Decision::Pending);
        assert!(planned_run.workflow.plan_ready(&plan));
        assert!(
            store::decide(
                conn,
                plan.version,
                Decision::Approved { feedback: None },
                "Reviewer"
            )
            .is_err()
        );
        let run = workflow::start(conn, start("no-gates"), SubmittedRoot, &no_final)?;
        assert!(!run.workflow.has(Stage::Plan));
        assert_eq!(run.workflow.max_automatic_revisions, 0);
        assert_eq!(
            workflow::start(conn, start("no-gates"), SubmittedRoot, &with_final)?.workflow,
            run.workflow
        );
        assert!(matches!(
            store::latest(conn, "no-gates"),
            Err(Error::NotFound)
        ));
        let action = crate::implementation::report(
            conn,
            crate::implementation::Report {
                ticket_id: "no-gates".into(),
                plan_version_id: None,
                worktree_root: saved_root.clone(),
                event: crate::implementation::Event::TurnEnded {
                    progress: "a".repeat(64),
                },
            },
        )?;
        assert_eq!(
            action,
            crate::implementation::Action::Continue { attempt: 1 }
        );
        workflow::start(conn, start("final-gate"), SubmittedRoot, &with_final)?;
        Ok(plan.version)
    })
    .await?;
    std::fs::write(root.join("feature.txt"), "done")?;
    git(&root, &["add", "feature.txt"])?;
    git(&root, &["commit", "-m", "Implement"])?;
    let head = git(&root, &["rev-parse", "HEAD"])?;
    let (no_gates, with_gate) = db
        .run(move |conn| {
            let send = |conn: &mut rusqlite::Connection, ticket: &str| {
                crate::revisions::submit(
                    conn,
                    crate::revisions::Submission {
                        ticket_id: ticket.into(),
                        plan_version_id: None,
                        title: None,
                        worktree_root: root_string.clone(),
                        head_sha: head.clone(),
                        target_ref: "refs/heads/main".into(),
                        expected_revision: None,
                        idempotency_key: "first".into(),
                        harness: None,
                        agent_model: "test/model".into(),
                        agent_session_id: None,
                        agent_reasoning: None,
                        verification: None,
                        attachments: Vec::new(),
                        checks: vec![],
                        automatic_rework: false,
                        addressed_root_cause_ids: vec![],
                    },
                    SubmittedRoot,
                    ClientIdentity {
                        name: "pi.dev".into(),
                        version: "1".into(),
                    },
                    ClientIdentity {
                        name: "test".into(),
                        version: "1".into(),
                    },
                    None,
                )
            };
            let no_gates = send(conn, "no-gates")?;
            assert_eq!(no_gates.stage, "complete");
            assert_eq!(no_gates.decision, Decision::Pending);
            assert!(no_gates.reviewed_by.is_none());
            assert!(
                crate::revisions::decide(
                    conn,
                    no_gates.revision_id,
                    Decision::Approved { feedback: None },
                    "Reviewer"
                )
                .is_err()
            );
            let with_gate = send(conn, "final-gate")?;
            assert_eq!(with_gate.stage, "approve_revision");
            assert!(with_gate.review_current && !with_gate.plan_current_and_approved);
            crate::revisions::decide(
                conn,
                with_gate.revision_id,
                Decision::Approved { feedback: None },
                "Reviewer",
            )?;
            assert_eq!(
                crate::revisions::status(conn, with_gate.revision_id)?.stage,
                "approved"
            );
            Ok((no_gates.revision_id, with_gate.revision_id))
        })
        .await?;
    let app = web::router(db, vec!["localhost".into()], Some("Reviewer".into()));
    for (id, status) in [
        (no_gates, StatusCode::CONFLICT),
        (with_gate, StatusCode::OK),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get(format!("/revisions/{id}/traceability.png"))
                    .header("host", "localhost")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), status);
    }
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/revisions/{no_gates}"))
                .header("host", "localhost")
                .body(Body::empty())?,
        )
        .await?;
    let body = String::from_utf8(to_bytes(response.into_body(), usize::MAX).await?.to_vec())?;
    assert!(body.contains("No human approval was recorded.") && !body.contains("Approve revision"));
    let response = app
        .oneshot(
            Request::get("/")
                .header("host", "localhost")
                .body(Body::empty())?,
        )
        .await?;
    let body = String::from_utf8(to_bytes(response.into_body(), usize::MAX).await?.to_vec())?;
    assert!(body.contains("no-gates") && body.contains("final-gate"));
    assert!(body.contains("class=\"status-pill\" data-state=\"complete\">Complete</span>"));
    Ok(())
}

#[tokio::test]
async fn command_room_streams_plan_decisions_and_blockers() -> anyhow::Result<()> {
    use futures_util::StreamExt;
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("plans.db"))?;
    let version = db
        .run(|conn| {
            let mut input = submission("command-room", None, "A plan");
            input.kaneo.title = Some("Review <this>".into());
            let version = submit(conn, input)?.version;
            conn.execute("INSERT INTO checks (plan_version_id, kind, name, status, profile_json, git_dir, adr_paths_json)
                VALUES (?1, 'agent', 'test-1', 'queued', '{}', '', '[]'),
                       (?1, 'agent', 'test-2', 'running', '{}', '', '[]')", [version])?;
            Ok(version)
        })
        .await?;
    let app = web::router(db.clone(), vec!["localhost".into()], None);
    let request = |path| {
        Request::builder()
            .uri(path)
            .header("host", "localhost")
            .body(Body::empty())
    };
    let page = app.clone().oneshot(request("/command-room")?).await?;
    assert_eq!(page.status(), StatusCode::OK);
    assert!(
        page.headers()["content-security-policy"]
            .to_str()?
            .contains("connect-src 'self'")
    );
    let html = String::from_utf8(to_bytes(page.into_body(), 100_000).await?.to_vec())?;
    assert!(html.contains("Review &lt;this&gt;"));
    assert!(html.contains("data-harness=\"pi\"") && html.contains("test/model"));
    assert!(html.contains(&format!("href=\"/reviews/{version}\"")));
    assert!(html.contains("role=\"radiogroup\" aria-label=\"Room view\""));
    assert!(html.contains("value=\"stage\" aria-controls=\"command-room-board\" checked"));
    assert!(html.contains("value=\"board\" aria-controls=\"room-workflows\""));
    assert!(
        html.contains("id=\"room-workflows\" aria-labelledby=\"room-workflows-heading\" hidden")
    );
    assert!(html.contains("Awaiting submission"));
    let list = app.clone().oneshot(request("/?view=list")?).await?;
    let list = String::from_utf8(to_bytes(list.into_body(), 100_000).await?.to_vec())?;
    assert!(list.contains("value=\"list\" aria-controls=\"room-list\" checked"));
    assert!(list.contains("class=\"btn site-command-room\""));
    assert!(list.contains("href=\"/\""));
    let board = app.clone().oneshot(request("/workflows")?).await?;
    assert_eq!(board.status(), StatusCode::OK);
    let board = String::from_utf8(to_bytes(board.into_body(), 100_000).await?.to_vec())?;
    assert!(board.contains("href=\"/workflows\" aria-current=\"page\">Board</a>"));
    assert!(board.contains("Awaiting submission") && !board.contains("Recent activity"));
    let live_board = app
        .clone()
        .oneshot(request("/command-room/events?board=true")?)
        .await?;
    let response = app
        .clone()
        .oneshot(request("/command-room/events")?)
        .await?;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut stream = response.into_body().into_data_stream();
    let next = |mut stream: axum::body::BodyDataStream| async move {
        let chunk = tokio::time::timeout(Duration::from_secs(8), stream.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("stream closed"))??;
        Ok::<_, anyhow::Error>((stream, String::from_utf8(chunk.to_vec())?))
    };
    let (incoming, event) = next(stream).await?;
    stream = incoming;
    assert!(event.contains("event: board") && event.contains("Agent activity"));
    assert!(event.contains("id=\"room-workflows-update\""));
    assert!(
        event.contains("data-workflow-ticket=\"ticket-1\" data-workflow-status=\"Plan checks\"")
    );
    let (board_stream, board_event) = next(live_board.into_body().into_data_stream()).await?;
    assert!(board_event.contains("Plan checks") && !board_event.contains("Recent activity"));
    assert!(!event.contains("Plan submitted") && !event.contains("Review plan"));
    db.run(move |conn| {
        conn.execute(
            "UPDATE checks SET status = 'passed' WHERE plan_version_id = ?1",
            [version],
        )?;
        Ok(())
    })
    .await?;
    let (incoming, event) = next(stream).await?;
    stream = incoming;
    assert!(event.contains("data-workflow-status=\"Review plan\""));
    assert!(event.contains("Plan v1 · <time"));
    assert!(event.contains("aria-label=\"Review checks\"") && event.contains("test-1"));
    assert!(event.contains("<dt>Checks</dt><dd class=\"command-room-outcomes\" tabindex=\"0\"><span class=\"badge\" data-state=\"approved\" data-variant=\"outline\">2 passed"));
    assert!(!event.contains("Plan checks finished"));
    let (_, board_event) = next(board_stream).await?;
    assert!(board_event.contains("Review plan") && !board_event.contains("Plan checks finished"));
    db.run(move |conn| {
        store::decide(
            conn,
            version,
            Decision::Approved { feedback: None },
            "Reviewer",
        )?;
        crate::implementation::report(
            conn,
            crate::implementation::Report {
                ticket_id: "ticket-1".into(),
                plan_version_id: Some(version),
                worktree_root: "/work/agents".into(),
                event: crate::implementation::Event::Blocked {
                    reason: "Missing test data".into(),
                },
            },
        )?;
        Ok(())
    })
    .await?;
    let (_, event) = next(stream).await?;
    assert!(event.contains("Implementation blocked") && event.contains("Missing test data"));
    assert!(!event.contains("data-workflow-status=\"Review plan\""));
    assert!(!event.contains("Plan approved"));
    let blocked_pill = "class=\"status-pill\" data-state=\"blocked\">Implementation blocked</span>";
    assert!(event.contains(blocked_pill));
    let board = app.clone().oneshot(request("/workflows")?).await?;
    let board = String::from_utf8(to_bytes(board.into_body(), 100_000).await?.to_vec())?;
    assert!(board.contains(blocked_pill));
    let reloaded = app.clone().oneshot(request("/command-room")?).await?;
    let html = String::from_utf8(to_bytes(reloaded.into_body(), 100_000).await?.to_vec())?;
    assert!(html.contains("On stage") && html.contains("Messages and Factory activity"));
    assert_eq!(html.matches("Plan checks finished").count(), 1);
    assert!(html.contains("Plan approved") && html.contains("data-entry=\"activity-2\""));
    assert!(html.contains("Europe/Amsterdam"));
    assert!(html.contains("2 passed") && html.contains("<strong>Reviewer</strong>"));
    db.run(move |conn| {
        conn.execute("INSERT INTO changes (id, ticket_id) VALUES (1, 'ticket-1')", [])?;
        conn.execute("INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key, target_branch, target_sha, base_sha, head_sha, title) VALUES (1, 1, ?1, 'r1', 'main', 'target', 'base', 'head', 'Fix <edge>')", [version])?;
        Ok(())
    }).await?;
    let page = app.clone().oneshot(request("/command-room")?).await?;
    let html = String::from_utf8(to_bytes(page.into_body(), 100_000).await?.to_vec())?;
    assert!(html.contains("<h3>Review &lt;this&gt;</h3>"));
    assert!(html.contains("Revision v1 · <time") && html.contains("No checks recorded"));
    assert!(
        html.contains(
            "The current revision, “Fix &lt;edge&gt;”, is waiting for a review decision."
        )
    );
    let live_room = app
        .clone()
        .oneshot(request("/command-room/events")?)
        .await?;
    let (stream, event) = next(live_room.into_body().into_data_stream()).await?;
    assert!(event.contains("Review code"));
    db.run(|conn| {
        conn.execute(
            "UPDATE revisions SET state = 'approved', reviewed_by = 'Reviewer',
             decided_at = CURRENT_TIMESTAMP WHERE id = 1",
            [],
        )?;
        Ok(())
    })
    .await?;
    let (_, event) = next(stream).await?;
    let page = app.clone().oneshot(request("/command-room")?).await?;
    let html = String::from_utf8(to_bytes(page.into_body(), 100_000).await?.to_vec())?;
    for room in [&html, &event] {
        assert!(room.contains("All caught up"));
        assert!(room.contains("data-workflow-status=\"Ready to publish\""));
        assert!(!room.contains("data-spotlight=\"ticket-1\""));
    }
    assert!(html.contains("Code approved") && !event.contains("Code approved"));
    let board = app.oneshot(request("/workflows")?).await?;
    let html = String::from_utf8(to_bytes(board.into_body(), 100_000).await?.to_vec())?;
    assert!(html.contains("Ready to publish") && html.contains("Fix &lt;edge&gt;"));
    Ok(())
}

#[tokio::test]
async fn follow_ups_persist_across_reviews_without_changing_decisions() -> anyhow::Result<()> {
    use crate::{
        follow_ups::{self, FollowUp, Record},
        workflow::{self, Stage},
    };

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plans.db");
    let db = Store::open(path.clone())?;
    let version = db.run(|conn| {
        let input = |number, stage| Record {
            ticket_id: "ticket-1".into(),
            follow_up: FollowUp {
                follow_up_ticket_id: format!("follow-up-{number}"),
                stage,
                ticket_key: Some(format!("ENG-{number}")),
                url: Some(format!("https://kaneo.example/eng/{number}")),
                reason: "Defer <cleanup> to a separate change.".into(),
            },
        };
        assert!(matches!(follow_ups::record(conn, input(100, Stage::Plan)), Err(Error::Invalid(_))));
        conn.execute("INSERT INTO tickets (id, repo, root) VALUES ('ticket-1', 'git@github.com:example/agents.git', '/work/agents')", [])?;
        let draft = submission("first", None, "Initial plan");
        let policy = workflow::Policy::default();
        workflow::record(conn, "ticket-1", draft.workspace.commit.as_deref().unwrap(), &policy)?;
        let recorded = follow_ups::record(conn, input(100, Stage::Plan))?;
        assert_eq!(follow_ups::record(conn, input(100, Stage::Plan))?, recorded);
        assert_eq!(follow_ups::list(conn, "ticket-1")?, vec![recorded]);
        assert!(matches!(follow_ups::record(conn, input(100, Stage::Implement)), Err(Error::Conflict(_))));
        let mut invalid = input(101, Stage::Plan);
        invalid.follow_up.url = Some("javascript:alert(1)".into());
        assert!(matches!(follow_ups::record(conn, invalid), Err(Error::Invalid(_))));
        let mut self_link = input(101, Stage::Plan);
        self_link.follow_up.follow_up_ticket_id = self_link.ticket_id.clone();
        assert!(matches!(follow_ups::record(conn, self_link), Err(Error::Invalid(_))));

        let plan = submit(conn, draft)?;
        assert_eq!(plan.follow_ups.len(), 1);
        for (number, stage) in (101..).zip(policy.stages.into_iter().skip(1)) {
            follow_ups::record(conn, input(number, stage))?;
        }
        assert_eq!(store::get(conn, plan.version)?.decision, Decision::Pending);
        let revised = submit(conn, submission("second", Some(plan.version), "Revised plan"))?;
        assert_eq!(revised.follow_ups.len(), 5);
        store::decide(conn, revised.version, Decision::Approved { feedback: None }, "Reviewer")?;
        conn.execute("INSERT INTO changes (id, ticket_id) VALUES (1, 'ticket-1')", [])?;
        conn.execute("INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key, target_branch, target_sha, base_sha, head_sha) VALUES (1, 1, ?1, 'revision', 'main', 'target', 'base', 'head')", [revised.version])?;
        let revision = crate::revisions::status(conn, 1)?;
        assert_eq!(revision.decision, Decision::Pending);
        assert_eq!(revision.follow_ups, revised.follow_ups);
        assert!(follow_ups::list(conn, "other-ticket")?.is_empty());
        Ok(revised.version)
    }).await?;

    let app = web::router(Store::open(path)?, vec!["localhost".into()], None);
    for path in [format!("/reviews/{version}"), "/revisions/1".into()] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header("host", "localhost")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let page = String::from_utf8(to_bytes(response.into_body(), usize::MAX).await?.to_vec())?;
        assert!(page.contains("Follow-ups (5)"));
        assert!(!page.contains("PR on GitHub"));
        assert!(page.contains("Deferred during Planning"));
        assert!(page.contains("https://kaneo.example/eng/100"));
        assert!(page.contains("Defer &lt;cleanup&gt; to a separate change."));
    }
    Ok(())
}

#[tokio::test]
async fn retry_plan_requeues_only_current_finished_agent_checks() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    Store::open(dir.path().join("plans.db"))?.run(|conn| {
        let old = submit(conn, submission("old", None, "Older plan"))?;
        let current = submit(conn, submission("new", Some(old.version), "Use existing credentials"))?;
        conn.execute(
            "INSERT INTO checks (plan_version_id, kind, name, status, profile_json, details, findings_json, error, adr_references_json, git_dir, adr_paths_json)
             VALUES (?1, 'agent', 'builtin:adr-review', 'failed', '{}', 'old summary', '[]', NULL, '{}', '/repo/.git', '[]'),
                    (?2, 'agent', 'builtin:adr-review', 'passed', '{}', 'historical summary', '[]', NULL, '{}', '/repo/.git', '[]'),
                    (?1, 'submitted', 'manual', 'passed', NULL, 'manual summary', NULL, NULL, NULL, NULL, NULL)",
            rusqlite::params![current.version, old.version],
        )?;
        assert!(matches!(crate::check_worker::retry_plan(conn, old.version), Err(Error::Conflict(_))));
        assert_eq!(crate::check_worker::retry_plan(conn, current.version)?, 1);
        assert!(matches!(crate::check_worker::retry_plan(conn, current.version), Err(Error::Conflict(_))));
        let retried = store::get(conn, current.version)?;
        assert_eq!(retried.plan, current.plan);
        assert_eq!(retried.decision, Decision::Pending);
        assert_eq!(retried.automatic_revisions_used, current.automatic_revisions_used);
        assert!(retried.checks.iter().any(|c| c.kind == Kind::Agent && c.status == Status::Queued && c.details.is_none()));
        assert!(retried.checks.iter().any(|c| c.kind == Kind::Submitted && c.details.as_deref() == Some("manual summary")));
        assert_eq!(store::get(conn, old.version)?.checks[0].details.as_deref(), Some("historical summary"));
        Ok(())
    }).await?;
    Ok(())
}

#[tokio::test]
async fn plan_finding_dismissal_matches_code_review_flow() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("reviews.db"))?;
    let seed = |conn: &mut rusqlite::Connection, id, status: &str| {
        conn.execute(r#"INSERT INTO checks (plan_version_id, kind, name, status, profile_json, git_dir, adr_paths_json, findings_json)
            VALUES (?1, 'agent', 'check-only', ?2, '{}', '', '[]',
            '[{"severity":"high","title":"Rollback gap","root_cause":"migration|rollback|missing-step","evidence":"No rollback step"},{"severity":"low","title":"Follow-up","evidence":"Later","disposition":"follow_up"}]')"#, rusqlite::params![id, status])
    };
    let first = db
        .run(move |conn| {
            let plan = submit(conn, submission("first", None, "Initial plan"))?;
            seed(conn, plan.version, "queued")?;
            Ok(plan.version)
        })
        .await?;
    let app = web::router(
        db.clone(),
        vec!["localhost".into()],
        Some("Reviewer".into()),
    );
    let post = |id, issue, origin, dismissed| {
        app.clone().oneshot(
            Request::post(format!("/reviews/{id}/findings/{issue}/dismiss"))
                .header("host", "localhost")
                .header("origin", origin)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("dismissed={dismissed}")))
                .unwrap(),
        )
    };
    let page = |id| {
        let response = app.clone().oneshot(
            Request::get(format!("/reviews/{id}"))
                .header("host", "localhost")
                .body(Body::empty())
                .unwrap(),
        );
        async move {
            Ok::<_, anyhow::Error>(String::from_utf8(
                to_bytes(response.await?.into_body(), 262_144)
                    .await?
                    .to_vec(),
            )?)
        }
    };
    let origin = "http://localhost";
    assert_eq!(
        post(first, 1, origin, true).await?.status(),
        StatusCode::CONFLICT
    );
    let cursor = db
        .run(move |conn| {
            conn.execute(
                "UPDATE checks SET status = 'failed' WHERE plan_version_id = ?1",
                [first],
            )?;
            Ok(store::get(conn, first)?.check_cursor())
        })
        .await?;
    let rendered = page(first).await?;
    assert!(
        rendered.contains("<span class=\"check-description\"><strong>Rollback gap</strong></span>")
    );
    assert!(rendered.contains("Dismiss issue: Rollback gap"));
    assert!(!rendered.contains("migration|rollback|missing-step"));
    assert_eq!(
        post(first, 1, "http://wrong.invalid", true).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(first, 2, origin, true).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let dismissed = post(first, 1, origin, true).await?;
    assert_eq!(dismissed.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        dismissed.headers()["location"],
        format!("/reviews/{first}#dismissed-findings")
    );
    let store::ReviewUpdate::ChecksChanged { checks, .. } = db
        .wait_for_review(
            "ticket-1".into(),
            first,
            Some(cursor),
            std::time::Duration::ZERO,
        )
        .await?
    else {
        anyhow::bail!("Dismissal did not wake the plan review wait");
    };
    assert_eq!(checks[0].findings.len(), 1);
    assert_eq!(checks[0].findings[0].title, "Follow-up");
    let second = db
        .run(move |conn| {
            let plan = store::get(conn, first)?;
            assert_eq!(plan.decision, Decision::Pending);
            assert_eq!(plan.checks[0].findings.len(), 2);
            let mut automatic = submission("automatic", Some(first), "Automatic rework");
            automatic.automatic_rework = true;
            assert!(matches!(submit(conn, automatic), Err(Error::Conflict(_))));
            let next = submit(conn, submission("second", Some(first), "Revised plan"))?;
            seed(conn, next.version, "failed")?;
            Ok(next.version)
        })
        .await?;
    assert_eq!(
        post(first, 1, origin, false).await?.status(),
        StatusCode::CONFLICT
    );
    let inherited = page(second).await?;
    assert!(inherited.contains("Dismissed issues (1)"));
    assert!(inherited.contains("Undo dismissal: Rollback gap"));
    assert!(!inherited.contains("1 need action"));
    let restored = post(second, 1, origin, false).await?;
    assert_eq!(restored.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        restored.headers()["location"],
        format!("/reviews/{second}#finding-groups")
    );
    assert!(page(second).await?.contains("1 need action"));
    Ok(())
}

#[tokio::test]
async fn review_stream_updates_only_checks_and_closes_when_finished() -> anyhow::Result<()> {
    use futures_util::StreamExt;
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("reviews.db"))?;
    let id = db.run(|conn| {
        let plan = submit(conn, submission("check-stream", None, "PLAN_BODY_NOT_FOR_EVENTS"))?;
        conn.execute("INSERT INTO checks (plan_version_id, kind, name, status, profile_json, git_dir, adr_paths_json)
            VALUES (?1, 'agent', 'check-only', 'queued', '{}', '', '[]')", [plan.version])?;
        Ok(plan.version)
    }).await?;
    let app = web::router(db.clone(), vec!["localhost".into()], None);
    let response = app
        .oneshot(
            Request::builder()
                .uri(format!("/reviews/{id}/check-events"))
                .header("host", "localhost")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut stream = response.into_body().into_data_stream();
    let queued = stream
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("no initial event"))??;
    let queued = std::str::from_utf8(&queued)?;
    assert!(queued.contains("event: checks") && queued.contains("check-only"));
    assert!(!queued.contains("PLAN_BODY_NOT_FOR_EVENTS"));
    assert!(!queued.contains("Refresh status"));
    db.run(move |conn| {
        conn.execute(
            "UPDATE checks SET status = 'passed' WHERE plan_version_id = ?1",
            [id],
        )?;
        Ok(())
    })
    .await?;
    let done = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no completion event"))??;
    let done = std::str::from_utf8(&done)?;
    assert!(done.contains("event: complete") && done.contains("All checks passed"));
    assert!(!done.contains("PLAN_BODY_NOT_FOR_EVENTS"));
    assert!(stream.next().await.is_none());
    Ok(())
}

#[tokio::test]
async fn revision_check_stream_replaces_progress_with_grouped_findings() -> anyhow::Result<()> {
    use futures_util::StreamExt;
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("reviews.db"))?;
    db.run(|conn| {
        let plan = submit(conn, submission("check-stream", None, "Review the change"))?;
        store::decide(conn, plan.version, Decision::Approved { feedback: None }, "Reviewer")?;
        conn.execute("INSERT INTO changes (id, ticket_id) VALUES (1, 'ticket-1')", [])?;
        conn.execute("INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key, target_branch, target_sha, base_sha, head_sha) VALUES (1, 1, ?1, 'revision', 'main', 'target', 'base', 'head')", [plan.version])?;
        conn.execute("INSERT INTO checks (revision_id, kind, name, status, profile_json, git_dir, adr_paths_json, findings_json) VALUES
            (1, 'agent', 'cleanup-review', 'failed', '{}', '', '[]', ?1),
            (1, 'agent', 'group-findings', 'queued', '{}', '', '[]', NULL),
            (1, 'agent', 'lint', 'passed', '{}', '', '[]', NULL),
            (1, 'agent', 'platform test', 'skipped', '{}', '', '[]', NULL)",
            [r#"[{"severity":"high","title":"Cleanup is incomplete","evidence":"The resource is retained."}]"#])?;
        Ok(())
    }).await?;
    let response = web::router(db.clone(), vec!["localhost".into()], None)
        .oneshot(
            Request::get("/revisions/1/check-events")
                .header("host", "localhost")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut stream = response.into_body().into_data_stream();
    let pending = stream
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("no initial event"))??;
    let pending = std::str::from_utf8(&pending)?;
    for value in [
        "event: checks",
        "Checks in progress",
        "group-findings",
        "cleanup-review",
    ] {
        assert!(pending.contains(value), "missing {value}");
    }
    for value in [
        "Checks need attention",
        "Findings by root cause",
        "check-summary",
    ] {
        assert!(!pending.contains(value), "unexpected {value}");
    }
    db.run(|conn| {
        conn.execute(
            "UPDATE checks SET status = 'passed' WHERE name = 'group-findings'",
            [],
        )?;
        Ok(())
    })
    .await?;
    let done = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no completion event"))??;
    let done = std::str::from_utf8(&done)?;
    for value in [
        "event: complete",
        "Findings by root cause",
        "Cleanup is incomplete",
        "2 passed",
        "1 skipped",
    ] {
        assert!(done.contains(value), "missing {value}");
    }
    for value in [
        "Checks in progress",
        "Checks need attention",
        "group-findings",
        "show-checks",
    ] {
        assert!(!done.contains(value), "unexpected {value}");
    }
    assert!(stream.next().await.is_none());
    Ok(())
}

#[tokio::test]
async fn finding_explanation_uses_saved_evidence_without_changing_review() -> anyhow::Result<()> {
    use std::{os::unix::fs::PermissionsExt, sync::Arc};

    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let pi = root.join("fake-pi");
    std::fs::write(
        &pi,
        r#"#!/bin/sh
case " $* " in *' --no-tools '*) ;; *) exit 1 ;; esac
case "$*" in *ELI5*) ;; *) exit 1 ;; esac
IFS= read -r model || exit 1
case "$model" in *'"modelId":"explain"'*) ;; *) exit 1 ;; esac
printf '%s\n' '{"type":"response","id":"model","success":true}'
IFS= read -r input || exit 1
case "$input" in *'Saved evidence'*) ;; *) exit 1 ;; esac
case "$input" in
  *reports*) case "$input" in *'Unrelated'*) exit 1 ;; *'Second report'*) ;; *) exit 1 ;; esac ;;
  *) case "$input" in *'Minor issue'*) ;; *) exit 1 ;; esac ;;
esac
case "$input" in *'Private plan text'*) exit 1 ;; esac
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"The app needs a **stopping point** when a request fails. <example>\n\nIf the server stays down, the app should give up. Instead, it might keep calling.\n\n```mermaid\nflowchart TD\nA[\"Server stays down\"] --> B[\"Expected: stop\"]\nA --> C[\"Possible: keep trying\"]\n```"}]}}'
printf '%s\n' '{"type":"agent_settled","aborted":false}'
IFS= read -r end || exit 0
"#,
    )?;
    std::fs::set_permissions(&pi, std::fs::Permissions::from_mode(0o700))?;
    let config_file = root.join("factory.toml");
    std::fs::write(
        &config_file,
        format!("pi = {pi:?}\npi_agent_dir = {root:?}\nreview_model = 'fixture/explain'\n"),
    )?;
    let config = crate::agent_config::FactoryConfig::discover(Some(&config_file), None)?
        .agents
        .ok_or_else(|| anyhow::anyhow!("missing runner"))?;
    let db = Store::open(root.join("factory.db"))?;
    let id = db.run(|conn| {
        let id = submit(conn, submission("explain", None, "Private plan text"))?.version;
        conn.execute(
            "INSERT INTO checks (plan_version_id, kind, name, status, profile_json, git_dir, adr_paths_json, findings_json)
             VALUES (?1, 'agent', 'test-check', 'failed', '{}', '/repo/.git', '[]', ?2)",
            rusqlite::params![id, r#"[{"severity":"low","title":"Minor follow-up","evidence":"Minor issue","disposition":"follow_up"},{"severity":"high","title":"Missing retry limit","evidence":"Saved evidence"}]"#],
        )?;
        conn.execute("INSERT INTO changes (id, ticket_id) VALUES (1, 'ticket-1')", [])?;
        conn.execute("INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key, target_branch, target_sha, base_sha, head_sha) VALUES (1, 1, ?1, 'revision', 'main', 'target', 'base', 'head')", [id])?;
        conn.execute("INSERT INTO checks (revision_id, kind, name, status, profile_json, git_dir, adr_paths_json, findings_json) VALUES
            (1, 'agent', 'test-check', 'failed', '{}', '', '[]', ?1),
            (1, 'agent', 'second-check', 'passed', '{}', '', '[]', ?2)", rusqlite::params![
                r#"[{"severity":"high","title":"Missing retry limit","evidence":"Saved evidence"},{"severity":"low","title":"Unrelated","evidence":"Another issue"}]"#,
                r#"[{"severity":"high","title":"Second report","evidence":"Retries continue","disposition":"duplicate","duplicate_of":{"title":"Missing retry limit"}}]"#,
            ])?;
        Ok(id)
    }).await?;
    let app = web::router(db.clone(), vec!["localhost".into()], None)
        .layer(axum::Extension(Arc::new(config)));
    for (path, field, target, buttons) in [
        (format!("/reviews/{id}"), "group", "1", 3),
        ("/revisions/1".to_owned(), "group", "1", 2),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get(path)
                    .header("host", "localhost")
                    .body(Body::empty())?,
            )
            .await?;
        let page = String::from_utf8(to_bytes(response.into_body(), 262_144).await?.to_vec())?;
        assert_eq!(
            page.matches("Explain this group in plain English\" aria-controls=")
                .count(),
            buttons
        );
        assert!(page.contains(&format!("name=\"{field}\" value=\"{target}\"")));
    }

    for (path, origin, selection, expected) in [
        (
            format!("/reviews/{id}"),
            "http://localhost",
            "check=test-check",
            StatusCode::OK,
        ),
        (
            format!("/reviews/{id}"),
            "http://localhost",
            "check=missing",
            StatusCode::NOT_FOUND,
        ),
        (
            "/revisions/1".to_owned(),
            "http://localhost",
            "group=1",
            StatusCode::OK,
        ),
        (
            "/revisions/1".to_owned(),
            "http://localhost",
            "group=3",
            StatusCode::NOT_FOUND,
        ),
        (
            format!("/reviews/{id}"),
            "http://untrusted.test",
            "check=test-check",
            StatusCode::FORBIDDEN,
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::post(format!("{path}/explain-finding"))
                    .header("host", "localhost")
                    .header("origin", origin)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(selection))?,
            )
            .await?;
        assert_eq!(response.status(), expected);
        if expected == StatusCode::OK {
            assert_eq!(
                response.headers()["content-type"],
                "text/html; charset=utf-8"
            );
            let html = String::from_utf8(to_bytes(response.into_body(), 4096).await?.to_vec())?;
            for fragment in [
                "<strong>stopping point</strong>",
                "&lt;example&gt;",
                "Instead, it might keep calling.",
                "class=\"language-mermaid\"",
            ] {
                assert!(html.contains(fragment), "missing {fragment}: {html}");
            }
        }
    }
    let version = db.run(move |conn| store::get(conn, id)).await?;
    assert_eq!(version.decision, Decision::Pending);
    assert_eq!(version.checks[0].status, Status::Failed);
    assert_eq!(version.checks[0].findings.len(), 2);
    Ok(())
}

#[tokio::test]
async fn command_room_chat_validates_persists_and_streams_the_combined_timeline()
-> anyhow::Result<()> {
    use futures_util::StreamExt;
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("chat.db");
    let db = Store::open(path.clone())?;
    let app = web::router(
        db.clone(),
        vec!["localhost".into()],
        Some("Room reviewer".into()),
    );
    let get = |path| {
        Request::builder()
            .uri(path)
            .header("host", "localhost")
            .body(Body::empty())
    };
    let send = |body: String, origin| {
        Request::builder()
            .method("POST")
            .uri("/command-room/chat")
            .header("host", "localhost")
            .header("origin", origin)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "text/plain")
            .body(Body::from(body))
    };
    for (body, origin, status) in [
        (
            "body=+%0A+".into(),
            "http://localhost",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            format!("body={}", "a".repeat(2001)),
            "http://localhost",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "body=blocked".into(),
            "http://elsewhere",
            StatusCode::FORBIDDEN,
        ),
    ] {
        assert_eq!(
            app.clone().oneshot(send(body, origin)?).await?.status(),
            status
        );
    }
    let read_only = web::router(db.clone(), vec!["localhost".into()], None);
    assert_eq!(
        read_only
            .oneshot(send("body=blocked".into(), "http://localhost")?)
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let response = app.clone().oneshot(get("/command-room/chat")?).await?;
    let mut stream = response.into_body().into_data_stream();
    let initial = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await?
        .unwrap()?;
    assert!(std::str::from_utf8(&initial)?.contains("No messages or activity yet"));
    let version = db.run(|conn| {
        let version = submit(conn, submission("chat-timeline", None, "A plan"))?.version;
        conn.execute("UPDATE command_room_activity SET occurred_at = '2000-01-01 00:00:00' WHERE plan_id = ?1", [version])?;
        Ok(version)
    }).await?;
    let activity = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await?
        .unwrap()?;
    assert!(std::str::from_utf8(&activity)?.contains("Plan submitted"));
    let response = app
        .oneshot(send(
            "body=+Hello+%3Croom%3E+&author=Impostor".into(),
            "http://localhost",
        )?)
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let update = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await?
        .unwrap()?;
    let update = std::str::from_utf8(&update)?;
    assert!(update.contains("event: chat") && update.contains("Hello &lt;room&gt;"));
    assert!(update.contains("Room reviewer") && !update.contains("Impostor"));
    assert!(
        update.find("data-entry=\"activity-1\"").unwrap()
            < update.find("data-entry=\"message-1\"").unwrap()
    );

    db.run(move |conn| {
        store::decide(
            conn,
            version,
            Decision::Approved { feedback: None },
            "Reviewer",
        )?;
        Ok(())
    })
    .await?;
    let activity = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await?
        .unwrap()?;
    let activity = std::str::from_utf8(&activity)?;
    assert!(activity.contains("Plan approved") && activity.contains("Hello &lt;room&gt;"));

    let reopened = web::router(Store::open(path)?, vec!["localhost".into()], None);
    let page = reopened.oneshot(get("/command-room")?).await?;
    let page = to_bytes(page.into_body(), 100_000).await?;
    let page = std::str::from_utf8(&page)?;
    assert!(page.contains("Hello &lt;room&gt;") && page.contains("Chat is read-only"));
    assert!(!page.contains("name=\"body\"") && !page.contains("room-activity-feed"));
    assert!(page.contains("Plan submitted") && page.contains("Plan approved"));
    Ok(())
}

#[tokio::test]
async fn command_room_previews_and_decides_the_exact_plan_version() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("room.db"))?;
    let id = db
        .run(|conn| {
            Ok(submit(
                conn,
                submission(
                    "room-preview",
                    None,
                    "# Plan preview\n\nRead this before approving.",
                ),
            )?
            .version)
        })
        .await?;
    let app = web::router(
        db.clone(),
        vec!["localhost".into()],
        Some("Room reviewer".into()),
    );
    let path = format!("/command-room/review/reviews/{id}");
    let page = app
        .clone()
        .oneshot(
            Request::get("/")
                .header("host", "localhost")
                .body(Body::empty())?,
        )
        .await?;
    let page = to_bytes(page.into_body(), 262_144).await?;
    let page = std::str::from_utf8(&page)?;
    assert!(!page.contains("<h1>Command Room</h1>"));
    assert!(page.contains("View plan"));
    assert!(page.contains(concat!(
        "<div class=\"command-room-chat-heading\"><h2 id=\"room-chat-heading\">Room chat</h2>",
        "<p class=\"command-room-connection review-meta\" id=\"command-room-connection\""
    )));
    assert!(page.contains(&format!("action=\"{path}\"")));
    let preview = app
        .clone()
        .oneshot(
            Request::get(&path)
                .header("host", "localhost")
                .body(Body::empty())?,
        )
        .await?;
    let preview = to_bytes(preview.into_body(), 100_000).await?;
    assert!(std::str::from_utf8(&preview)?.contains("Read this before approving."));
    for (body, expected) in [
        ("decision=changes", StatusCode::UNPROCESSABLE_ENTITY),
        (
            "decision=approve&feedback=Looks+good",
            StatusCode::NO_CONTENT,
        ),
        ("decision=changes&feedback=Too+late", StatusCode::CONFLICT),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::post(&path)
                    .header("host", "localhost")
                    .header("origin", "http://localhost")
                    .header("accept", "text/plain")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(body))?,
            )
            .await?;
        assert_eq!(response.status(), expected);
    }
    let plan = db.run(move |conn| store::get(conn, id)).await?;
    assert_eq!(
        plan.decision,
        Decision::Approved {
            feedback: Some("Looks good".into())
        }
    );
    Ok(())
}
