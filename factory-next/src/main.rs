use std::{net::SocketAddr, path::PathBuf};

use axum::{
    Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse},
    routing::{get, post},
};
use clap::Parser;
use maud::{DOCTYPE, html};
mod markdown;
mod revision;
mod submit_tool;

const MAX_PLAN: usize = 64 * 1024;
const ID_LENGTH: usize = 32;

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:8411")]
    bind: SocketAddr,
    #[arg(long)]
    workflow_artifacts: PathBuf,
    #[arg(long)]
    legacy_plans: Option<PathBuf>,
}

#[derive(Clone)]
struct Plans {
    root: PathBuf,
    legacy: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let state = Plans {
        root: args.workflow_artifacts,
        legacy: args.legacy_plans,
    };
    let local = SocketAddr::from(([127, 0, 0, 1], args.bind.port()));
    let local_listener = tokio::net::TcpListener::bind(local).await?;
    let local_app = local_viewer().with_state(state.clone());
    if args.bind == local {
        eprintln!("Factory Next listening at {}", args.bind);
        axum::serve(local_listener, local_app).await?;
    } else {
        let listener = tokio::net::TcpListener::bind(args.bind).await?;
        eprintln!("Factory Next listening at {}", args.bind);
        tokio::try_join!(
            axum::serve(local_listener, local_app).into_future(),
            axum::serve(listener, viewer().with_state(state)).into_future(),
        )?;
    }
    Ok(())
}

fn local_viewer() -> Router<Plans> {
    viewer()
        .route("/mcp/{turn}", post(submit_tool::http))
        .layer(DefaultBodyLimit::max(MAX_PLAN * 6 + 4096))
}

fn viewer() -> Router<Plans> {
    Router::new()
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .route("/plans/{id}", get(view_plan))
        .route("/revisions/{id}", get(revision::view))
        .route("/highlight.js", get(revision::highlight))
        .route("/revision.js", get(revision::script))
        .route("/revision-highlight.js", get(revision::worker))
        .route(
            "/plan.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("assets/plan-next.css"),
                )
            }),
        )
        .route(
            "/inter-latin.woff2",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "font/woff2")],
                    include_bytes!("assets/inter-latin.woff2").as_slice(),
                )
            }),
        )
        .route(
            "/mermaid.js",
            get(|| async { javascript(include_str!("assets/mermaid.min.js")) }),
        )
        .route(
            "/diagrams.js",
            get(|| async { javascript(include_str!("assets/diagrams.js")) }),
        )
}

fn asset(mime: &'static str, source: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, mime)], source)
}

fn javascript(source: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript")], source)
}

#[derive(PartialEq, serde::Deserialize, serde::Serialize)]
struct Draft {
    title: Option<String>,
    markdown: String,
}

impl Draft {
    fn validate(&mut self) -> Result<(), &'static str> {
        if self.markdown.trim().is_empty() {
            return Err("Markdown must not be empty");
        }
        if self.markdown.len() > MAX_PLAN {
            return Err("Markdown must not exceed 64 KiB");
        }
        if let Some(title) = &mut self.title {
            if title.trim().is_empty()
                || title.chars().count() > 200
                || title
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            {
                return Err("Title must be one nonempty line of at most 200 characters");
            }
            *title = title.trim().to_owned();
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == ID_LENGTH && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

async fn read_plan(state: Plans, id: String) -> Result<Draft, StatusCode> {
    if !valid_id(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let path = state.root.join("plans").join(format!("{id}.json"));
    match tokio::fs::read(path).await {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let legacy = state.legacy.ok_or(StatusCode::NOT_FOUND)?;
            match tokio::fs::read(legacy.join(format!("{id}.json"))).await {
                Ok(bytes) => {
                    return serde_json::from_slice(&bytes)
                        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => return Err(StatusCode::INTERNAL_SERVER_ERROR),
            }
            let markdown = tokio::fs::read_to_string(legacy.join(id))
                .await
                .map_err(|error| match error.kind() {
                    std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                })?;
            Ok(Draft {
                title: None,
                markdown,
            })
        }
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn view_plan(
    State(state): State<Plans>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let draft = read_plan(state, id).await?;
    let (title, markdown) = if let Some(title) = &draft.title {
        (title.as_str(), draft.markdown.as_str())
    } else {
        draft
            .markdown
            .split_once('\n')
            .and_then(|(heading, markdown)| Some((heading.strip_prefix("# ")?.trim(), markdown)))
            .filter(|(title, _)| !title.is_empty())
            .unwrap_or(("Plan review", &draft.markdown))
    };
    let (body, diagrams) = markdown::render(markdown);
    let body = html! {
        main {
            header {
                p.kicker { "Factory Next · Plan review" }
                h1 { (title) }
                p { "Approve, reject, or request changes in Fabro." }
            }
            article.plan-markdown { (body) }
        }
    };
    let scripts: &[&str] = if diagrams {
        &["/mermaid.js", "/diagrams.js"]
    } else {
        &[]
    };
    Ok(page(title, body, scripts))
}

fn page(title: &str, body: maud::Markup, scripts: &[&str]) -> axum::response::Response {
    let page = html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · Factory Next" }
                link rel="stylesheet" href="/plan.css";
                @for script in scripts { script src=(script) defer {} }
            }
            body { (body) }
        }
    };
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self'; worker-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src data:; frame-ancestors 'none'; base-uri 'none'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(page.into_string()),
    ).into_response()
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn mcp_stages_a_draft_privately_and_the_viewer_reads_the_workflow_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let state = Plans {
            root: dir.path().to_owned(),
            legacy: None,
        };
        let local = local_viewer().with_state(state.clone());
        let network = viewer().with_state(state);
        let turn = "b".repeat(ID_LENGTH);
        let id = "a".repeat(ID_LENGTH);
        let path = format!("/plans/{id}");
        let staging = dir.path().join("submissions").join(&turn);
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir(dir.path().join("plans")).unwrap();
        let post = || {
            Request::post(format!("/mcp/{turn}"))
                .header("content-type", "application/json")
                .body(Body::from(r###"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"submit_plan_draft","arguments":{"title":"A typed title","markdown":"# Keep this heading in the body\n\n## TL;DR\n\n<script>alert(1)</script>"}}}"###))
                .unwrap()
        };
        assert_eq!(
            network.clone().oneshot(post()).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let response = local.oneshot(post()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let result: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(result["result"]["isError"], false);
        assert_eq!(
            network
                .clone()
                .oneshot(Request::get(&path).body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        std::fs::rename(
            staging.join("draft.json"),
            dir.path().join("plans").join(format!("{id}.json")),
        )
        .unwrap();
        let page = network
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers()[header::REFERRER_POLICY], "no-referrer");
        let body = to_bytes(page.into_body(), 4096).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("<title>A typed title · Factory Next</title>"));
        assert!(html.contains("<h1>Keep this heading in the body</h1>"));
        assert!(html.contains("<h2>TL;DR</h2>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>alert"));
    }
}
