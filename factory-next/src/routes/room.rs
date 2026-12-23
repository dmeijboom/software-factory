use std::{convert::Infallible, time::Duration};

use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{
        Html, IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::get,
};
use maud::{Markup, html};

use crate::{Fabro, fabro::Run, page};

pub(crate) fn router() -> Router<Fabro> {
    Router::new()
        .route("/", get(room))
        .route("/room/runs", get(fragment))
        .route("/room/events", get(events))
        .route("/runs/{id}", get(detail))
}

async fn room(State(fabro): State<Fabro>) -> Response {
    let runs = match fabro.runs().await {
        Ok(runs) => run_list(&runs),
        Err(_) => html! { p { "Fabro is unavailable. The room will retry." } },
    };
    page(
        "Command Room",
        html! {
            main.room {
                header {
                    p.kicker { "Factory Next" }
                    h1 { "Command Room" }
                    p { "Recent Fabro runs and their review artifacts." }
                }
                section aria-labelledby="runs-heading" {
                    div.room-heading {
                        h2 id="runs-heading" { "Recent runs" }
                        p id="room-live" role="status" { "Connecting…" }
                    }
                    div id="room-runs" { (runs) }
                }
            }
        },
        &["/room.js"],
    )
}

async fn fragment(State(fabro): State<Fabro>) -> Result<Html<String>, StatusCode> {
    Ok(Html(run_list(&fabro.runs().await?).into_string()))
}

fn run_list(runs: &[Run]) -> Markup {
    if runs.is_empty() {
        return html! { p { "No runs yet." } };
    }
    html! {
        ul.run-list {
            @for run in runs {
                li {
                    a.run-row href=(format!("/runs/{}", run.id)) {
                        span {
                            strong { (&run.title) }
                            small { (&run.workflow.slug) }
                        }
                        (status(run))
                    }
                }
            }
        }
    }
}

fn status(run: &Run) -> Markup {
    let kind = run.lifecycle.status.kind.as_str();
    let label = match kind {
        "blocked" => "Waiting",
        "running" => "Running",
        "succeeded" => "Succeeded",
        "failed" | "dead" => "Failed",
        "paused" => "Paused",
        "submitted" | "pending" | "runnable" | "starting" => "Queued",
        _ => "Other",
    };
    html! { span.run-status data-status=(kind) { (label) } }
}

pub(crate) fn review_navigation(id: &str) -> Markup {
    html! {
        nav.room-nav aria-label="Review navigation" {
            a href="/" { "Command Room" }
            a href=(format!("/runs/{id}")) { "Run details" }
        }
    }
}

async fn detail(
    State(fabro): State<Fabro>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    let (run, artifacts) = tokio::try_join!(fabro.run(&id), fabro.artifacts(&id))?;
    let plan = artifacts.plan()?.is_some();
    let revision = artifacts.revision()?.is_some();
    Ok(page(
        &run.title,
        html! {
            main.room {
                header {
                    nav.room-nav aria-label="Review navigation" { a href="/" { "Command Room" } }
                    p.kicker { (&run.workflow.slug) }
                    h1 { (&run.title) }
                    p { (status(&run)) " · " a href=(fabro.link(&id)) { "Open in Fabro" } }
                }
                section aria-labelledby="review-heading" {
                    h2 id="review-heading" { "Review artifacts" }
                    @if plan || revision {
                        ul.run-list {
                            @if plan { li { a.run-row href=(format!("/runs/{id}/plan")) { "View plan" } } }
                            @if revision { li { a.run-row href=(format!("/runs/{id}/revision")) { "View code" } } }
                        }
                    } @else {
                        p { "No plan or code review artifacts are available yet." }
                    }
                }
            }
        },
        &[],
    ))
}

// The browser only needs an invalidation, not the contents of Fabro's event payloads.
fn data_line(line: &mut Vec<u8>, chunk: &[u8]) -> bool {
    let mut event = false;
    for &byte in chunk {
        if byte == b'\n' {
            line.clear();
        } else if line.len() < 5 {
            line.push(byte);
            event |= line == b"data:";
        }
    }
    event
}

async fn events(State(fabro): State<Fabro>) -> Result<Response, StatusCode> {
    let mut upstream = fabro.events().await?;
    let stream = async_stream::stream! {
        let mut line = Vec::with_capacity(5);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while let Ok(Ok(Some(chunk))) = tokio::time::timeout_at(deadline, upstream.chunk()).await {
            if data_line(&mut line, &chunk) {
                yield Ok::<_, Infallible>(Event::default().event("refresh").data("changed"));
            }
        }
    };
    Ok((
        [(header::HeaderName::from_static("x-accel-buffering"), "no")],
        Sse::new(stream).keep_alive(KeepAlive::default()),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidates_for_data_even_across_chunks_but_not_heartbeats() {
        let mut line = vec![];
        assert!(!data_line(&mut line, b": keepalive\nevent: update\nda"));
        assert!(data_line(&mut line, b"ta: {\"secret\":"));
        assert!(!data_line(&mut line, b"\"data: inside payload\"}\n\n"));
        assert!(data_line(&mut line, b"data: another\n\n"));
    }
}
