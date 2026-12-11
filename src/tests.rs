use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use tower::ServiceExt;

use crate::{
    store::{self, Decision, Error, Store, Submission, Workspace},
    web,
};

fn submission(key: &str, previous: Option<i64>, plan: &str) -> Submission {
    Submission {
        ticket_id: "ticket-1".into(),
        workspace: Workspace {
            repo: "example/agents".into(),
            root: "/work/agents".into(),
            change_id: "sytxtxlzylxmwyvrvqywwmzszslyosrq".into(),
        },
        plan: plan.into(),
        expected_version: previous,
        idempotency_key: key.into(),
    }
}

#[tokio::test]
async fn persistence_retries_and_stale_writes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plans.db");
    let db = Store::open(path.clone())?;
    let (first, second) = db
        .run(|conn| {
            let v1 = store::submit(conn, submission("first", None, "Initial plan"))?;
            store::decide(conn, v1.version, Decision::Approved)?;
            let v2 = store::submit(conn, submission("second", Some(v1.version), "Revised plan"))?;
            assert_eq!(v2.decision, Decision::Pending);
            assert_eq!(v2.number, 2);

            let retry = store::submit(conn, submission("first", None, "Initial plan"))?;
            assert_eq!(
                (retry.version, retry.current_version),
                (v1.version, v2.version)
            );
            assert!(matches!(
                store::submit(conn, submission("first", None, "Different payload")),
                Err(Error::Conflict(_))
            ));
            assert!(matches!(
                store::submit(conn, submission("stale", Some(v1.version), "Stale plan")),
                Err(Error::Conflict(_))
            ));
            let mut wrong_workspace = submission("wrong", Some(v2.version), "Wrong workspace");
            wrong_workspace.workspace.root = "/another/workspace".into();
            assert!(matches!(
                store::submit(conn, wrong_workspace),
                Err(Error::Conflict(_))
            ));
            Ok((v1.version, v2.version))
        })
        .await?;
    drop(db);
    Store::open(path)?
        .run(move |conn| {
            assert_eq!(store::get(conn, first)?.decision, Decision::Approved);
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
    let app = web::router(db.clone(), vec![host.into()]);
    let first = db
        .run(|conn| store::submit(conn, submission("first", None, "<script>test</script>")))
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
    let response = app
        .clone()
        .oneshot(req("GET", &root, host, None, "")?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 262_144).await?;
    let body = std::str::from_utf8(&body)?;
    assert!(body.contains("&lt;script&gt;test&lt;/script&gt;"));
    assert!(body.contains("Approve version 1"));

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
    let blank = app
        .clone()
        .oneshot(req("POST", &changes, host, origin, "feedback=++")?)
        .await?;
    assert_eq!(blank.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let response = app
        .clone()
        .oneshot(req("POST", &changes, host, origin, "feedback=Add+tests")?)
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
            store::submit(
                conn,
                submission("second", Some(v1.version), "Add unit tests"),
            )
        })
        .await?;
    let stale = app
        .clone()
        .oneshot(req("POST", &approve, host, origin, "")?)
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
    let approve_v2 = format!("/reviews/{}/approve", second.version);
    let response = app
        .oneshot(req("POST", &approve_v2, host, origin, "")?)
        .await?;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let latest = db.run(|conn| store::latest(conn, "ticket-1")).await?;
    assert_eq!(
        (latest.version, latest.decision),
        (second.version, Decision::Approved)
    );
    Ok(())
}
