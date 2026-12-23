use std::{net::SocketAddr, path::PathBuf};

use axum::{
    Router,
    http::{StatusCode, header},
    response::{Html, IntoResponse},
    routing::get,
};
use clap::Parser;
use maud::{DOCTYPE, html};
mod markdown;
mod routes {
    pub(crate) mod plans;
    pub(crate) mod revisions;
}

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:8411")]
    bind: SocketAddr,
    #[arg(long)]
    fabro_review_reader: PathBuf,
}

async fn read_with_helper(
    reader: PathBuf,
    run: String,
    kind: &'static str,
    limit: usize,
) -> Result<Option<Vec<u8>>, StatusCode> {
    use std::{
        io::Read,
        process::{Command, Stdio},
    };
    tokio::task::spawn_blocking(move || {
        let unavailable = |_| StatusCode::BAD_GATEWAY;
        let mut child = Command::new(reader)
            .arg(run)
            .arg(kind)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(unavailable)?;
        let mut bytes = Vec::new();
        let read = child
            .stdout
            .take()
            .ok_or(StatusCode::BAD_GATEWAY)?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes);
        if read.is_err() || bytes.len() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(StatusCode::BAD_GATEWAY);
        }
        match child.wait().map_err(unavailable)?.code() {
            Some(0) => Ok(Some(bytes)),
            Some(4) => Ok(None),
            _ => Err(StatusCode::BAD_GATEWAY),
        }
    })
    .await
    .map_err(|_| StatusCode::BAD_GATEWAY)?
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args = Args::parse();
    let local = SocketAddr::from(([127, 0, 0, 1], args.bind.port()));
    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    let app = viewer().with_state(args.fabro_review_reader);
    eprintln!("Factory Next listening at {}", args.bind);
    if args.bind == local {
        axum::serve(listener, app).await?;
    } else {
        let local = tokio::net::TcpListener::bind(local).await?;
        tokio::try_join!(
            axum::serve(listener, app.clone()).into_future(),
            axum::serve(local, app).into_future(),
        )?;
    }
    Ok(())
}

fn viewer() -> Router<PathBuf> {
    Router::new()
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .merge(routes::plans::router())
        .merge(routes::revisions::router())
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

fn javascript(source: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript")], source)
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
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn review_pages_have_no_filesystem_fallback() {
        let app = viewer().with_state(PathBuf::from("/dev/null/fabro-api-reader"));
        for (path, expected) in [
            ("/plans/example", StatusCode::NOT_FOUND),
            ("/revisions/example", StatusCode::NOT_FOUND),
            (
                "/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/plan",
                StatusCode::BAD_GATEWAY,
            ),
        ] {
            let response = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{path}");
        }
    }
}
