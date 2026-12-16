use std::sync::Arc;

use axum::{
    Extension, Form,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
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
pub(super) struct Selection {
    check: String,
    index: usize,
}

pub(super) fn button(path: &str, check: &str, index: usize, result: &str) -> Markup {
    html! {
        form.finding-explanation method="post" action=(format!("{path}/explain-finding")) {
            input type="hidden" name="check" value=(check);
            input type="hidden" name="index" value=(index);
            button.btn.finding-explanation-trigger type="submit" data-variant="ghost" data-size="icon-sm"
                aria-label="Explain finding in simple terms" title="Explain finding in simple terms" aria-controls=(result) {
                "?"
            }
        }
    }
}

pub(super) async fn plan(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(slot): Extension<Slot>,
    config: Option<Extension<Arc<Config>>>,
    Form(selection): Form<Selection>,
) -> Response {
    explain(db, RunOwner::Plan(id), slot, config, selection).await
}

pub(super) async fn revision(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(slot): Extension<Slot>,
    config: Option<Extension<Arc<Config>>>,
    Form(selection): Form<Selection>,
) -> Response {
    explain(db, RunOwner::Revision(id), slot, config, selection).await
}

async fn explain(
    db: Store,
    owner: RunOwner,
    slot: Slot,
    config: Option<Extension<Arc<Config>>>,
    Selection { check, index }: Selection,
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
    let finding = db
        .run(move |conn| {
            let finding = checks::list(conn, owner)?
                .into_iter()
                .find(|candidate| candidate.kind == Kind::Agent && candidate.name == check)
                .and_then(|candidate| candidate.findings.into_iter().nth(index));
            Ok(finding.map(|finding| (check, finding)))
        })
        .await;
    match finding {
        Ok(Some((check, finding))) => {
            match check_worker::explain_finding(&config, &check, &finding).await {
                Ok(answer) => answer.into_response(),
                Err(message) => (StatusCode::BAD_GATEWAY, message).into_response(),
            }
        }
        Ok(None) => (StatusCode::NOT_FOUND, "Finding not found.").into_response(),
        Err(error) => {
            eprintln!("Could not load finding for explanation: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not load the finding.",
            )
                .into_response()
        }
    }
}
