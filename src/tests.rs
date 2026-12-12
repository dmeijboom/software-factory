use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use tower::ServiceExt;

use crate::{
    store::{
        self, Attribution, ClientIdentity, Decision, Error, GitIdentity, Kaneo, Store, Submission,
        Workspace,
    },
    web,
};

fn submission(key: &str, previous: Option<i64>, plan: &str) -> Submission {
    Submission {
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
        expected_version: previous,
        idempotency_key: key.into(),
    }
}

fn submit(conn: &mut rusqlite::Connection, input: Submission) -> Result<store::Version, Error> {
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
            store::decide(conn, v1.version, Decision::Approved, "First Reviewer")?;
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
            assert_eq!(first.decision, Decision::Approved);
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
        .run(|conn| submit(conn, submission("first", None, "<script>test</script>")))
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
            "No plans match",
            "Ship the review directory",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(req("GET", &format!("/{query}"), host, None, "")?)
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
    assert!(body.contains(">Plan review</span>"));
    assert!(body.contains("&lt;script&gt;test&lt;/script&gt;"));
    assert!(body.contains("Approve version 1"));
    assert!(body.contains("https://github.com/example/agents"));
    assert!(body.contains("value=\"Configured Git Name\""));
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
    assert_eq!(body.matches("name=\"reviewer\"").count(), 1);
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
    let missing_reviewer = app
        .clone()
        .oneshot(req("POST", &approve, host, origin, "reviewer=")?)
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
    assert!(body.contains("Open current version"));
    let current_page = app
        .clone()
        .oneshot(req(
            "GET",
            &format!("/reviews/{}", second.version),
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
            "reviewer=Another+Reviewer",
        )?)
        .await?;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let latest = db.run(|conn| store::latest(conn, "ticket-1")).await?;
    assert_eq!(latest.reviewed_by.as_deref(), Some("Another Reviewer"));
    assert_eq!(
        (latest.version, latest.decision),
        (second.version, Decision::Approved)
    );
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
    assert!(!body.contains("Confirm cancellation"));
    let body = app
        .oneshot(req("GET", "/?state=cancelled", host, None, "")?)
        .await?
        .into_body();
    let body = to_bytes(body, 262_144).await?;
    assert!(std::str::from_utf8(&body)?.contains("Ship the review directory"));
    db.run(move |conn| {
        let latest = store::latest(conn, "ticket-1")?;
        assert_eq!(latest.previous_decision, Some(Decision::Approved));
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
        conn.execute_batch(include_str!("schema.sql"))?;
        conn.execute_batch(
            "INSERT INTO tickets VALUES ('legacy', 'example/legacy', '/legacy', 'change');
            INSERT INTO versions (ticket_id, number, plan, idempotency_key, state, decided_at)
            VALUES ('legacy', 1, 'Original plan', 'original', 'approved', CURRENT_TIMESTAMP);",
        )?;
    }
    {
        let conn = rusqlite::Connection::open(&path)?;
        conn.execute_batch(include_str!("metadata.sql"))?;
        conn.execute("UPDATE versions SET submitted_by = 'Old Submitter'", [])?;
    }
    Store::open(path.clone())?
        .run(|conn| {
            let version = store::latest(conn, "legacy")?;
            assert_eq!(version.plan, "Original plan");
            assert_eq!(version.decision, Decision::Approved);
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
fn renders_markdown_and_detects_diagrams_without_enabling_raw_html() {
    let source = "## Checks\n\n- [x] Compile **first**\n\n| Task | Result |\n| --- | --- |\n| Build | OK |\n\n<script>alert(1)</script>\n\n[Unsafe](javascript:alert%281%29) and [docs](https://example.com).\n\n```mermaid\nflowchart TD\nA --> B\n```";
    let (page, diagrams) = crate::markdown::render(source);
    let page = page.into_string();
    assert!(diagrams);
    for expected in [
        "<h2>Checks</h2>",
        "type=\"checkbox\"",
        "<strong>first</strong>",
        "<table>",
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
async fn review_wait_observes_browser_decisions_and_rejects_stale_versions() -> anyhow::Result<()> {
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plans.db");
    let db = Store::open(path.clone())?;
    let web_db = Store::open(path)?;
    let host = "localhost:8401";
    let app = web::router(web_db.clone(), vec![host.into()], None);
    let first = db
        .run(|conn| submit(conn, submission("first", None, "Initial plan")))
        .await?;
    let poll = |version, duration| db.wait_for_review("ticket-1".into(), version, duration);
    let short = Duration::from_millis(20);
    assert!(!poll(first.version, short).await?);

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
    assert!(wait.await?);

    let second = web_db
        .run(move |conn| {
            let version = submit(conn, submission("second", Some(first.version), "Add tests"))?;
            store::decide(conn, version.version, Decision::Approved, "Reviewer")?;
            Ok(version.version)
        })
        .await?;
    assert!(matches!(
        poll(first.version, short).await,
        Err(Error::Conflict(_))
    ));
    assert!(poll(second, short).await?);
    web_db
        .run(move |conn| store::cancel(conn, second, "Reviewer", "No longer needed"))
        .await?;
    assert!(poll(second, short).await?);
    Ok(())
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
        let mut request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", host);
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        let response = app.clone().oneshot(request.body(Body::empty())?).await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    Ok(())
}

#[tokio::test]
async fn revision_migration_preserves_existing_plans() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plans.db");
    let legacy = rusqlite::Connection::open(&path)?;
    for migration in [
        include_str!("schema.sql"),
        include_str!("metadata.sql"),
        include_str!("git.sql"),
        include_str!("trace.sql"),
        include_str!("run.sql"),
        include_str!("mcp_client.sql"),
        include_str!("revisions.sql"),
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
            assert_eq!(plan.decision, Decision::Approved);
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
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path().join("plans.db"))?;
    let plan = db
        .run(|conn| {
            let plan = submit(conn, submission("first", None, "Initial plan"))?;
            store::decide(conn, plan.version, Decision::Approved, "Reviewer")?;
            conn.execute(
                "INSERT INTO changes (id, ticket_id) VALUES (1, ?1)",
                [&plan.ticket_id],
            )?;
            for number in [1, 2] {
                conn.execute(
                    "INSERT INTO revisions (change_id, number, plan_version_id, idempotency_key,
                  target_branch, target_sha, base_sha, head_sha, checks_json)
                 VALUES (1, ?1, ?2, ?1, 'main', ?3, ?3, 'unreadable', ?4)",
                    rusqlite::params![number, plan.version, plan.workspace.commit,
                        r#"[{"name":"<check>","status":"passed"},{"name":"lint","status":"failed","details":"<failure>"},{"name":"integration","status":"skipped"}]"#],
                )?;
            }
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
            "Approve revision 1",
        ),
        ("/".into(), "Revision history (2)", "Review change"),
        ("/revisions/2".into(), "Check results", "Git diff"),
        ("/revisions/2?tab=checks".into(), "&lt;check&gt;", "<check>"),
        (
            "/revisions/2?tab=changes".into(),
            "The revision does not have valid Git snapshot IDs.",
            "Check results",
        ),
    ] {
        let response = app.clone().oneshot(request(&path, None, origin)?).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 262_144).await?;
        let body = std::str::from_utf8(&body)?;
        assert!(body.contains(expected), "{path}: {expected}");
        if path == "/revisions/2" || path.ends_with("?tab=checks") {
            assert!(body.contains("href=\"/revisions/2\" aria-current=\"page\""));
            assert!(body.contains("class=\"check-tag\" data-check-state=\"failed\""));
            for text in [
                "1 passed",
                "1 failed",
                "1 skipped",
                "&lt;failure&gt;",
                "Your decision",
            ] {
                assert!(body.contains(text), "{path}: {text}");
            }
            assert!(!body.contains("Git diff"));
        }
        if path == "/" {
            assert!(body.contains("aria-label=\"Plan review\""));
            assert!(body.contains("aria-label=\"Code review\""));
            assert!(body.contains("class=\"directory-status\" data-state=\"approved\""));
            assert!(body.contains("class=\"directory-status\" data-state=\"pending\""));
        }
        if path == "/" || path.starts_with("/reviews/") {
            assert!(body.contains("href=\"/revisions/2\""));
            assert!(body.contains("href=\"/revisions/1\""));
        }
        assert!(!body.contains(excluded), "{path}: {excluded}");
    }
    let feedback = Some("reviewer=Git+Reviewer&feedback=Please+resubmit");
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
    db.run(|conn| {
        let revision = crate::revisions::get(conn, 2)?;
        assert_eq!(revision.feedback.as_deref(), Some("Please resubmit"));
        assert_eq!(revision.reviewed_by.as_deref(), Some("Git Reviewer"));
        assert_eq!(revision.history[0].state, "changes_requested");
        Ok(())
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn submits_and_retains_git_revisions_for_browser_review() -> anyhow::Result<()> {
    use crate::{
        agent_config::Config, agent_runs, git::RequesterWorktree::SubmittedRoot, revisions,
    };
    use std::os::unix::fs::PermissionsExt;
    use std::{fs, path::Path, process::Command, time::Duration};

    fn git(root: &Path, args: &[&str]) -> anyhow::Result<String> {
        let output = Command::new("git")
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
    git(&root, &["add", "ADR.md"])?;
    git(&root, &["commit", "-m", "Plan base"])?;
    let base = git(&root, &["rev-parse", "HEAD"])?;
    git(&root, &["switch", "-c", "work"])?;
    fs::write(root.join("feature.txt"), "first\n")?;
    fs::write(root.join("ADR.md"), "proposed constraint")?;
    git(&root, &["add", "feature.txt", "ADR.md"])?;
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
case " $* " in *' --no-tools '* ) ;; *) exit 1 ;; esac
IFS= read -r model || exit 1
case "$model" in *'"modelId":"review-model"'* ) ;; *) exit 1 ;; esac
printf '%s\n' '{"type":"response","id":"model","success":true}'
IFS= read -r prompt || exit 1
case "$prompt" in *'target_adrs\":[{\"path\":\"ADR.md\",\"text\":\"approved constraint\"}]'* ) ;; *) exit 1 ;; esac
printf '%s\n' '{"type":"response","id":"review","success":true,"data":{"disposition":"started"}}'
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"{\"findings\":[{\"severity\":\"medium\",\"title\":\"ADR conflict\",\"evidence\":\"<not HTML>\",\"path\":\"feature.txt\",\"line\":1,\"adr\":\"ADR.md\"}]}"}]}}'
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
[agents.adr-review]
runner = "pi"
model = "fixture/review-model"
prompt_file = "review.md"
tools = "snapshot-readonly"
output = "review-findings"
timeout_seconds = 5
[[workflows]]
on = "revision.submitted"
agent = "adr-review"
input = "revision-snapshot"
repositories = ["github:example/review-repo"]
adr_paths = ["ADR.md"]
"#,
            pi,
            dir.path()
        ),
    )?;
    let config = Config::discover(None, Some(dir.path()))?
        .ok_or_else(|| anyhow::anyhow!("default agent workflow should be active"))?;
    let db = Store::open(dir.path().join("plans.db"))?;
    let request = move |plan_version_id,
                        expected_revision,
                        idempotency_key: &str,
                        head_sha: &str| revisions::Submission {
        ticket_id: "ticket-1".into(),
        plan_version_id,
        worktree_root: root_string.clone(),
        head_sha: head_sha.into(),
        target_ref: "refs/heads/main".into(),
        expected_revision,
        idempotency_key: idempotency_key.into(),
        harness: None,
        agent_model: "test/code-model".into(),
        agent_session_id: Some("code-session".into()),
        agent_reasoning: Some("medium".into()),
        checks: vec![revisions::Check {
            name: "cargo test".into(),
            status: revisions::CheckStatus::Passed,
            details: Some("12 tests passed".into()),
        }],
    };
    let (plan, first) = db
        .run({
            let (base, head, root, request) =
                (base.clone(), head.clone(), root.clone(), request.clone());
            let config = config.clone();
            move |conn| {
                let mut input = submission("plan", None, "Implement feature");
                input.workspace.root = request(0, None, "", "").worktree_root;
                input.workspace.commit = Some(base.clone());
                let plan = submit(conn, input)?.version;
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
                store::decide(conn, plan, Decision::Approved, "Reviewer")?;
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
                let runs = agent_runs::list(conn, first.revision_id)?;
                assert_eq!(runs.len(), 1);
                assert_eq!(runs[0].state, "queued");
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
                different.checks.clear();
                assert!(matches!(
                    submit_revision(conn, different, SubmittedRoot, &config),
                    Err(Error::Conflict(_))
                ));
                Ok((plan, first.revision_id))
            }
        })
        .await?;
    let worker = tokio::spawn(agent_runs::work(db.clone(), config.clone()));
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let runs = db
                .run(move |conn| Ok(agent_runs::list(conn, first)?))
                .await?;
            if runs[0].state == "errored" || runs[0].state == "completed" {
                break Ok::<_, Error>(runs);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    worker.abort();
    let runs = result??;
    assert_eq!(runs[0].state, "completed", "{:?}", runs[0].error);
    assert_eq!(runs[0].findings[0].title, "ADR conflict");
    let response = web::router(db.clone(), vec!["127.0.0.1:8401".into()], None)
        .oneshot(
            Request::builder()
                .uri(format!("/revisions/{first}"))
                .header("host", "127.0.0.1:8401")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = String::from_utf8(to_bytes(response.into_body(), usize::MAX).await?.to_vec())?;
    for value in [
        "adr-review",
        "fixture/review-model",
        "<details class=\"agent-check\">",
        "Agent · Advisory",
        "1 finding",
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
    let poll = |id| revisions::wait(&db, "ticket-1".into(), id, Duration::ZERO);
    assert_eq!(poll(first).await?.decision, Decision::Pending);
    db.run(move |conn| {
        revisions::decide(
            conn,
            first,
            Decision::request_changes("Add a case")?,
            "Reviewer",
        )
    })
    .await?;
    assert_eq!(
        poll(first).await?.decision,
        Decision::request_changes("Add a case")?
    );

    fs::write(root.join("feature.txt"), "second\n")?;
    git(&root, &["commit", "-am", "Address feedback"])?;
    let next_head = git(&root, &["rev-parse", "HEAD"])?;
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
            Ok(second.revision_id)
        })
        .await?;
    assert!(matches!(poll(first).await, Err(Error::Conflict(_))));
    git(&root, &["switch", "main"])?;
    db.run(move |conn| revisions::decide(conn, second, Decision::Approved, "Reviewer"))
        .await?;
    assert_eq!(poll(second).await?.decision, Decision::Approved);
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
