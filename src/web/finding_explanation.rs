use std::sync::Arc;

use axum::{
    Extension, Form,
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use maud::{Markup, html};
use serde::Deserialize;
use tokio::sync::Semaphore;

use crate::{
    agent_config::Config,
    check_worker,
    checks::{self, Kind},
    store::{RunOwner, Store},
};

#[derive(Clone)]
pub(super) struct Slot(Arc<Semaphore>);

impl Default for Slot {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(1)))
    }
}

#[derive(Deserialize)]
pub(super) struct PlanSelection {
    check: Option<String>,
    group: Option<usize>,
}

#[derive(Deserialize)]
pub(super) struct GroupSelection {
    group: usize,
}

enum Selection {
    Check(String),
    Group(usize),
}

pub(super) fn button(path: &str, field: &str, value: &str, result: &str) -> Markup {
    html! {
        form.finding-explanation method="post" action=(format!("{path}/explain-finding")) {
            input type="hidden" name=(field) value=(value);
            button.btn.finding-explanation-trigger type="submit" data-variant="ghost" data-size="icon-sm"
                aria-label="Explain this group in plain English" title="Explain this group in plain English" aria-controls=(result) {
                "?"
            }
        }
    }
}

pub(super) fn panel(result: &str) -> Markup {
    html! {
        div.finding-explanation-panel {
            strong { "In plain English" }
            div.finding-explanation-result id=(result) role="status" {}
        }
    }
}

pub(super) async fn plan(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(slot): Extension<Slot>,
    config: Option<Extension<Arc<Config>>>,
    Form(selection): Form<PlanSelection>,
) -> Response {
    let selection = match (selection.check, selection.group) {
        (Some(check), None) => Selection::Check(check),
        (None, Some(group)) => Selection::Group(group),
        _ => return (StatusCode::BAD_REQUEST, "Select one check or group.").into_response(),
    };
    explain(db, RunOwner::Plan(id), slot, config, selection).await
}

pub(super) async fn revision(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(slot): Extension<Slot>,
    config: Option<Extension<Arc<Config>>>,
    Form(selection): Form<GroupSelection>,
) -> Response {
    explain(
        db,
        RunOwner::Revision(id),
        slot,
        config,
        Selection::Group(selection.group),
    )
    .await
}

async fn explain(
    db: Store,
    owner: RunOwner,
    slot: Slot,
    config: Option<Extension<Arc<Config>>>,
    selection: Selection,
) -> Response {
    let Some(Extension(config)) = config else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "No explanation agent is configured.",
        )
            .into_response();
    };
    let Ok(_permit) = slot.0.try_acquire() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "An explanation is already running. Try again shortly.",
        )
            .into_response();
    };
    let evidence = db
        .run(move |conn| {
            let checks = checks::list(conn, owner)?;
            if checks.iter().any(|check| check.status.pending()) {
                return Ok(None);
            }
            Ok(match selection {
                Selection::Check(name) => checks.into_iter()
                    .find(|check| check.kind == Kind::Agent && check.name == name && !check.findings.is_empty())
                    .map(|check| serde_json::json!({"check": check.name, "findings": check.findings})),
                Selection::Group(id) => checks::finding_groups(&checks).into_iter()
                    .find(|group| group.id == id)
                    .map(|group| serde_json::json!(group)),
            })
        })
        .await;
    match evidence {
        Ok(Some(evidence)) => match check_worker::explain_finding(&config, &evidence).await {
            Ok(answer) => Html(crate::markdown::render_note(&answer).into_string()).into_response(),
            Err(message) => (StatusCode::BAD_GATEWAY, message).into_response(),
        },
        Ok(None) => (StatusCode::NOT_FOUND, "Finding group not found.").into_response(),
        Err(error) => {
            eprintln!("Could not load finding group for explanation: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not load the finding group.",
            )
                .into_response()
        }
    }
}
