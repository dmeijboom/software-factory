use std::{convert::Infallible, time::Duration};

use axum::{
    Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{
        Html, IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::get,
};
use maud::{Markup, html};
use serde::Deserialize;

use crate::{Fabro, fabro::Run, page};

pub(crate) fn router() -> Router<Fabro> {
    Router::new()
        .route("/", get(room))
        .route("/room/runs", get(fragment))
        .route("/room/events", get(events))
        .route("/runs/{id}", get(detail))
}

#[derive(Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum View {
    #[default]
    Stage,
    Board,
    List,
    #[serde(other)]
    Unknown,
}

impl View {
    fn name(self) -> &'static str {
        match self {
            Self::Stage | Self::Unknown => "Stage",
            Self::Board => "Board",
            Self::List => "List",
        }
    }

    fn icon(self) -> Markup {
        html! {
            svg viewBox="0 0 24 24" aria-hidden="true" {
                @match self {
                    Self::Stage | Self::Unknown => {
                        rect x="3" y="4" width="18" height="16" rx="2" {}
                        rect x="7" y="8" width="10" height="8" rx="1" {}
                    },
                    Self::Board => {
                        rect x="3" y="4" width="18" height="16" rx="2" {}
                        path d="M9 4v16m6-16v16" {}
                    },
                    Self::List => { path d="M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01" {} },
                }
            }
        }
    }
}

#[derive(Default, Deserialize)]
struct RoomView {
    #[serde(default)]
    view: View,
    run: Option<String>,
}

async fn room(State(fabro): State<Fabro>, Query(selection): Query<RoomView>) -> Response {
    let runs = fabro.runs().await;
    let content = workspace(&fabro, &selection, runs.as_deref().ok()).await;
    page(
        "Command Room",
        html! {
            header.room-topbar {
                a.room-brand href="/" { span aria-hidden="true" { "SF" } "Software Factory" }
                h1 { "Command Room" }
                p id="room-live" role="status" { "Connecting…" }
            }
            main.command-room id="room-runs" { (content) }
        },
        &["/room.js"],
    )
}

async fn fragment(
    State(fabro): State<Fabro>,
    Query(selection): Query<RoomView>,
) -> Result<Html<String>, StatusCode> {
    Ok(Html(
        workspace(&fabro, &selection, Some(&fabro.runs().await?))
            .await
            .into_string(),
    ))
}

async fn workspace(fabro: &Fabro, selection: &RoomView, runs: Option<&[Run]>) -> Markup {
    let view = if selection.view == View::Unknown {
        View::Stage
    } else {
        selection.view
    };
    html! {
        @if let Some(runs) = runs {
            @match view {
                View::Stage | View::Unknown => { (stage(fabro, runs, selection.run.as_deref()).await) },
                View::Board => { (board(runs)) },
                View::List => {
                    section.room-panel.room-main aria-labelledby="room-list-heading" {
                        header { h2 id="room-list-heading" { "Recent runs" } }
                        (run_list(&runs.iter().collect::<Vec<_>>(), "No runs yet."))
                    }
                },
            }
        } @else {
            section.room-panel.room-main aria-label=(view.name()) {
                header { h2 { (view.name()) } }
                p.room-empty { "Fabro is unavailable. The room will retry." }
            }
        }
        nav.room-controls aria-label="Room view" {
            div.room-switch {
                @for (option, href) in [(View::Stage, "/"), (View::Board, "/?view=board"), (View::List, "/?view=list")] {
                    a href=(href) aria-current=[(option == view).then_some("page")] { (option.icon()) (option.name()) }
                }
            }
        }
        aside.room-panel.room-activity aria-labelledby="room-activity-heading" {
            header { h2 id="room-activity-heading" { "Run activity" } }
            (run_list(&runs.unwrap_or_default().iter().take(6).collect::<Vec<_>>(), "No recent activity."))
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Lane {
    Attention,
    Active,
    Waiting,
    Failed,
    Finished,
}

fn lane(run: &Run) -> Lane {
    match run.lifecycle.status.kind.as_str() {
        "blocked" | "paused" => Lane::Attention,
        "running" | "starting" => Lane::Active,
        "submitted" | "pending" | "runnable" => Lane::Waiting,
        "failed" | "dead" => Lane::Failed,
        _ => Lane::Finished,
    }
}

async fn stage(fabro: &Fabro, runs: &[Run], requested: Option<&str>) -> Markup {
    let queue: Vec<_> = runs
        .iter()
        .filter(|run| lane(run) == Lane::Attention)
        .collect();
    let current = queue
        .iter()
        .copied()
        .find(|run| Some(run.id.as_str()) == requested)
        .or_else(|| queue.first().copied());
    let (plan, changes) = if let Some(run) = current {
        fabro
            .artifacts(&run.id)
            .await
            .ok()
            .map_or((false, false), |artifacts| {
                (
                    artifacts.plan().is_ok_and(|plan| plan.is_some()),
                    artifacts
                        .revision()
                        .is_ok_and(|revision| revision.is_some()),
                )
            })
    } else {
        (false, false)
    };
    html! {
        section.room-panel.room-main.room-stage aria-labelledby="room-stage-heading" {
            header {
                h2 id="room-stage-heading" { "On stage" }
                span.room-count aria-label=(format!("{} runs need attention", queue.len())) { (queue.len()) }
            }
            div.room-focus {
                @if let Some(run) = current {
                    article.room-spotlight data-run-id=(&run.id) {
                        (status(run))
                        h3 { (&run.title) }
                        p.room-context { (&run.workflow.slug) }
                        p.room-reason { "This run is waiting for attention in Fabro." }
                        div.room-actions {
                            @if plan {
                                a.room-action href=(format!("/runs/{}/plan", run.id)) { "View plan" }
                            }
                            @if changes {
                                a.room-action href=(format!("/runs/{}/revision", run.id)) { "View changes" }
                            }
                            @if !plan && !changes {
                                a.room-action href=(format!("/runs/{}", run.id)) { "Open run" }
                            }
                        }
                    }
                } @else {
                    div.room-spotlight.room-idle {
                        span aria-hidden="true" { "✓" }
                        h3 { "All caught up" }
                        p.room-context { "Nothing needs your attention right now." }
                    }
                }
            }
            @if queue.len() > 1 {
                nav.room-queue aria-label="Action queue" {
                    h3 { "Action queue" }
                    div.room-tiles {
                        @for run in queue {
                            a href=(format!("/?run={}", run.id)) aria-current=[current.is_some_and(|selected| selected.id == run.id).then_some("true")] {
                                small { (status_label(run)) }
                                strong { (&run.title) }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn board(runs: &[Run]) -> Markup {
    html! {
        section.room-panel.room-main aria-labelledby="room-board-heading" {
            header { h2 id="room-board-heading" { "Workflow board" } }
            div.room-lanes {
                @for (group, title, empty) in [
                    (Lane::Attention, "Needs you", "No decisions or blockers right now."),
                    (Lane::Active, "Agent activity", "No runs in progress."),
                    (Lane::Waiting, "Queued", "No runs waiting to start."),
                    (Lane::Failed, "Failed", "No recent failures."),
                ] {
                    @let rows = runs.iter().filter(|run| lane(run) == group).collect::<Vec<_>>();
                    section.room-lane aria-label=(title) {
                        h3 { (title) span.room-count { (rows.len()) } }
                        (run_list(&rows, empty))
                    }
                }
            }
        }
    }
}

fn run_list(runs: &[&Run], empty: &str) -> Markup {
    if runs.is_empty() {
        return html! { p.room-empty { (empty) } };
    }
    html! {
        ul.room-run-list {
            @for run in runs {
                li {
                    a.room-run-link href=(format!("/runs/{}", run.id)) {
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

fn status_label(run: &Run) -> &'static str {
    match run.lifecycle.status.kind.as_str() {
        "blocked" => "Waiting",
        "running" => "Running",
        "succeeded" => "Succeeded",
        "failed" | "dead" => "Failed",
        "paused" => "Paused",
        "submitted" | "pending" | "runnable" | "starting" => "Queued",
        _ => "Other",
    }
}

fn status(run: &Run) -> Markup {
    html! { span.run-status data-status=(&run.lifecycle.status.kind) { (status_label(run)) } }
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
