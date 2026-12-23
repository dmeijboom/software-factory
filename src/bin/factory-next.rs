use std::{net::SocketAddr, path::PathBuf};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse},
    routing::{get, post},
};
use clap::Parser;
use maud::{DOCTYPE, html};
use software_factory::render_plan_markdown;

const MAX_PLAN: usize = 64 * 1024;
const ID_LENGTH: usize = 32;

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:8411")]
    bind: SocketAddr,
    #[arg(long, default_value = "http://127.0.0.1:8411")]
    origin: String,
    #[arg(long)]
    store: PathBuf,
}

#[derive(Clone)]
struct Plans {
    root: PathBuf,
    origin: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    tokio::fs::create_dir_all(&args.store).await?;
    let state = Plans {
        root: args.store,
        origin: args.origin.trim_end_matches('/').to_owned(),
    };
    let local = SocketAddr::from(([127, 0, 0, 1], args.bind.port()));
    let local_listener = tokio::net::TcpListener::bind(local).await?;
    let local_app = viewer()
        .route("/api/plans", post(publish))
        .route("/api/plans/{id}", get(raw_plan))
        .layer(DefaultBodyLimit::max(MAX_PLAN))
        .with_state(state.clone());
    if args.bind == local {
        eprintln!("Factory Next listening at {}", state.origin);
        axum::serve(local_listener, local_app).await?;
    } else {
        let listener = tokio::net::TcpListener::bind(args.bind).await?;
        eprintln!("Factory Next listening at {}", state.origin);
        tokio::try_join!(
            axum::serve(local_listener, local_app).into_future(),
            axum::serve(listener, viewer().with_state(state)).into_future(),
        )?;
    }
    Ok(())
}

fn viewer() -> Router<Plans> {
    Router::new()
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .route("/plans/{id}", get(view_plan))
        .route(
            "/plan.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../assets/plan-next.css"),
                )
            }),
        )
        .route(
            "/inter-latin.woff2",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "font/woff2")],
                    include_bytes!("../assets/inter-latin.woff2").as_slice(),
                )
            }),
        )
        .route(
            "/mermaid.js",
            get(|| async { javascript(include_str!("../assets/mermaid.min.js")) }),
        )
        .route(
            "/diagrams.js",
            get(|| async { javascript(include_str!("../assets/diagrams.js")) }),
        )
}

fn javascript(source: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript")], source)
}

#[derive(serde::Deserialize)]
struct Draft {
    markdown: String,
}

async fn publish(
    State(state): State<Plans>,
    Json(Draft { markdown: body }): Json<Draft>,
) -> Result<impl IntoResponse, StatusCode> {
    if body.len() > MAX_PLAN {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    if body.trim().is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let id = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let mut file = tempfile::Builder::new()
            .prefix("")
            .rand_bytes(ID_LENGTH)
            .tempfile_in(state.root)?;
        file.write_all(body.as_bytes())?;
        let (_, path) = file.keep()?;
        Ok::<_, anyhow::Error>(format!(
            "{}/plans/{}",
            state.origin,
            path.file_name().unwrap_or_default().to_string_lossy()
        ))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .map_err(|error| {
        eprintln!("Could not save plan: {error}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        id,
    ))
}

async fn read_plan(state: Plans, id: String) -> Result<String, StatusCode> {
    if id.len() != ID_LENGTH || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err(StatusCode::NOT_FOUND);
    }
    tokio::fs::read_to_string(state.root.join(id))
        .await
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        })
}

async fn raw_plan(
    State(state): State<Plans>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        read_plan(state, id).await?,
    ))
}

async fn view_plan(
    State(state): State<Plans>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let source = read_plan(state, id).await?;
    let (title, markdown) = source
        .split_once('\n')
        .and_then(|(heading, markdown)| Some((heading.strip_prefix("# ")?.trim(), markdown)))
        .filter(|(title, _)| !title.is_empty())
        .unwrap_or(("Plan review", &source));
    let (body, diagrams) = render_plan_markdown(markdown);
    let page = html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · Factory Next" }
                link rel="stylesheet" href="/plan.css";
                @if diagrams {
                    script src="/mermaid.js" defer {} script src="/diagrams.js" defer {}
                }
            }
            body {
                main {
                    header {
                        p.kicker { "Factory Next · Plan review" }
                        h1 { (title) }
                        p { "Approve, reject, or request changes in Fabro." }
                    }
                    article.plan-markdown { (body) }
                }
            }
        }
    };
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src data:; frame-ancestors 'none'; base-uri 'none'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(page.into_string()),
    ))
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
    async fn private_publish_and_rendered_view_use_distinct_routes() {
        let dir = tempfile::tempdir().unwrap();
        let state = Plans {
            root: dir.path().to_owned(),
            origin: "http://viewer".into(),
        };
        let local = viewer()
            .route("/api/plans", post(publish))
            .with_state(state.clone());
        let network = viewer().with_state(state);
        let post = || {
            Request::post("/api/plans")
                .header("content-type", "application/json")
                .body(Body::from(
                    r###"{"markdown":"## TL;DR\n\n<script>alert(1)</script>"}"###,
                ))
                .unwrap()
        };
        assert_eq!(
            network.clone().oneshot(post()).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let response = local.oneshot(post()).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let url = to_bytes(response.into_body(), 256).await.unwrap();
        let path = std::str::from_utf8(&url)
            .unwrap()
            .strip_prefix("http://viewer")
            .unwrap();
        let page = network
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers()[header::REFERRER_POLICY], "no-referrer");
        let body = to_bytes(page.into_body(), 4096).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("<h2>TL;DR</h2>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>alert"));
    }
}
