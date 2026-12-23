use axum::{
    Extension, Form,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use maud::{Markup, html};
use serde::Deserialize;

use crate::{
    revisions,
    store::{self, Decision, Store},
    web::{MISSING_REVIEWER, WebError, diff::Patch, reviewer_identity},
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Reviews,
    Revisions,
}

pub(crate) async fn preview(
    State(db): State<Store>,
    Path((kind, id)): Path<(Kind, i64)>,
) -> Result<Html<String>, WebError> {
    let (title, body) = match kind {
        Kind::Reviews => {
            let plan = db.run(move |conn| store::get(conn, id)).await?;
            let title = crate::web::plan_title(&plan).to_owned();
            let (document, _) = crate::markdown::render(&plan.plan);
            (
                title,
                html! { article.plan-document aria-label="Implementation plan" { div.plan-markdown { (document) } } },
            )
        }
        Kind::Revisions => {
            let revision = db.run(move |conn| revisions::get(conn, id)).await?;
            let title = revision
                .history
                .iter()
                .find(|entry| entry.id == id)
                .and_then(|entry| entry.title.clone())
                .or_else(|| {
                    revision
                        .adoption
                        .as_ref()
                        .map(|source| source.title.clone())
                })
                .unwrap_or_else(|| revision.ticket_id.clone());
            let diff =
                tokio::task::spawn_blocking(move || revision.preview(&revision.base_sha, true))
                    .await
                    .map_err(store::Error::from)?;
            let download = format!("/revisions/{id}/patch");
            (
                title,
                html! {
                    @match diff {
                        Ok(ref preview) if !preview.files.is_empty() => {
                            div.diff-body { (Patch::from_preview(preview).render(Some(&download))) }
                        }
                        Ok(_) => { p { "No changes between the recorded base and head." } }
                        Err(message) => { p { (message) } }
                    }
                },
            )
        }
    };
    Ok(Html(
        html! { div data-room-preview=(title) { (body) } }.into_string(),
    ))
}

pub(super) fn decision_form(
    href: &str,
    has_reviewer: bool,
    can_approve: bool,
    notes_required: bool,
) -> Markup {
    let action = format!("/command-room/review{href}");
    html! {
        form.command-room-decision method="post" action=(action) data-room-decision {
            @if !has_reviewer { p.review-meta { (MISSING_REVIEWER) } }
            @else if !can_approve { p.review-meta { "Approval requires a Git-bound plan." } }
            label.field {
                span.label { "Feedback" }
                textarea.textarea name="feedback" rows="5" maxlength="4096" placeholder=(if notes_required { "Optional for approval; required to request changes" } else { "Optional feedback" }) {}
            }
            div.command-room-decision-buttons {
                button.btn type="submit" name="decision" value="changes" data-variant="outline" disabled[!has_reviewer] { "Request changes" }
                button.btn type="submit" name="decision" value="approve" disabled[!has_reviewer || !can_approve] { "Approve" }
            }
            p.review-meta data-room-decision-error role="alert" hidden {}
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Approve,
    Changes,
}

#[derive(Deserialize)]
pub(crate) struct ReviewInput {
    decision: Action,
    #[serde(default)]
    feedback: String,
}

pub(crate) async fn decide(
    State(db): State<Store>,
    Path((kind, id)): Path<(Kind, i64)>,
    Extension(reviewer): Extension<Option<String>>,
    headers: HeaderMap,
    Form(input): Form<ReviewInput>,
) -> Result<Response, WebError> {
    let reviewer = reviewer_identity(reviewer)?;
    let decision = match input.decision {
        Action::Approve => Decision::approve(&input.feedback)?,
        Action::Changes if matches!(kind, Kind::Reviews) => {
            Decision::request_changes(&input.feedback)?
        }
        Action::Changes => Decision::ChangesRequested {
            feedback: input.feedback,
        },
    };
    db.run(move |conn| match kind {
        Kind::Reviews => store::decide(conn, id, decision, &reviewer),
        Kind::Revisions => revisions::decide(conn, id, decision, &reviewer),
    })
    .await?;
    Ok(
        if headers
            .get(header::ACCEPT)
            .is_some_and(|accept| accept == "text/plain")
        {
            StatusCode::NO_CONTENT.into_response()
        } else {
            Redirect::to("/").into_response()
        },
    )
}
