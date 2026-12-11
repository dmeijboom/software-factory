use super::{
    Extension, Form, Html, Path, Redirect, ReviewForm, State, WebError, html, review_layout,
    reviewer_field,
};
use crate::{
    revisions::{self, Revision},
    store::{Decision, Error, REVIEW_STATES, Store},
};

pub(super) async fn review(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
) -> Result<Html<String>, WebError> {
    let (revision, diff) = db
        .run(move |conn| {
            let tx = conn.transaction()?;
            let revision = revisions::get(&tx, id)?;
            tx.commit()?;
            let diff = revision.diff();
            Ok((revision, diff))
        })
        .await?;
    render(id, &revision, diff, reviewer.as_deref())
}

fn status(state: &str, latest: bool) -> (&str, &str) {
    if state == "pending" && !latest {
        return ("Superseded", "outline");
    }
    REVIEW_STATES
        .iter()
        .find(|(key, _, _)| *key == state)
        .map_or(("Unknown", "outline"), |(_, label, variant)| {
            (*label, *variant)
        })
}

fn render(
    id: i64,
    revision: &Revision,
    diff: Result<String, &str>,
    reviewer: Option<&str>,
) -> Result<Html<String>, WebError> {
    let entry = revision
        .history
        .iter()
        .find(|entry| entry.id == id)
        .ok_or(Error::NotFound)?;
    let latest = revision.history.first().is_some_and(|entry| entry.id == id);
    let (label, variant) = status(&entry.state, latest);
    let plan = &revision.plan;
    let title = plan
        .kaneo
        .title
        .as_deref()
        .or(plan.kaneo.ticket_key.as_deref())
        .unwrap_or(&plan.ticket_id);
    let path = format!("/revisions/{id}");
    let can_approve = diff.as_ref().is_ok_and(|text| !text.is_empty());
    Ok(review_layout(
        title,
        html! {
            header.review-header {
                div.review-title {
                    h1 { (title) }
                    span.badge data-variant=(variant) { (label) }
                    span.badge data-variant="outline" { "Revision " (entry.number) }
                }
                div.review-meta.review-context {
                    a href=(format!("/reviews/{}", plan.version)) { "Plan version " (plan.number) }
                    (super::repository_link(&crate::git::repository(&plan.workspace.repo)))
                    span { "Submitted " (revision.submitted_at) " UTC" }
                }
            }
            @if entry.state == "pending" && !revision.can_decide(id) {
                section.card.notice {
                    header {
                        h2 { "This revision is read-only" }
                        p { "Only the latest revision of the current approved plan can receive a decision." }
                    }
                }
            }
            div.review-grid {
                article.card aria-labelledby="diff" {
                    header { h2 id="diff" { "Git diff" } }
                    div.change-diff {
                        p.review-meta {
                            "Target: " code { (revision.target_branch) } " @ " (short_sha(&revision.target_sha))
                            " · Base: " (short_sha(&revision.base_sha)) " · Head: " (short_sha(&revision.head_sha))
                            @if let Some(source) = &revision.source_branch {
                                " · Source: " code { (source) }
                            }
                        }
                        @match diff {
                            Ok(text) if text.is_empty() => { p { "No changes between the recorded base and head." } }
                            Ok(text) => {
                                pre.diff-lines { @for line in text.lines() {
                                    @let tone = if line.starts_with('+') { "addition" } else if line.starts_with('-') { "deletion" } else if line.starts_with("@@") { "hunk" } else { "" };
                                    span data-tone=(tone) { (line) }
                                } }
                            }
                            Err(message) => { p role="status" { (message) } }
                        }
                        details {
                            summary { "Submitted checks" }
                            @if revision.checks_json == "[]" {
                                p.review-meta { "No check results submitted." }
                            } @else {
                                pre.diff-lines { (&revision.checks_json) }
                            }
                        }
                    }
                }
                div.review-aside.review-sidebar {
                    @if let Some(by) = &revision.reviewed_by {
                        section.card {
                            header {
                                h2 { "Review decision" }
                                p { (label) " by " (by) @if let Some(at) = &revision.decided_at { " · " (at) " UTC" } }
                            }
                            @if let Some(feedback) = &revision.feedback { div.plan-text { (feedback) } }
                        }
                    }
                    @if revision.can_decide(id) {
                        section.card aria-labelledby="decision" {
                            header {
                                h2 id="decision" { "Your decision" }
                                @if !can_approve { p { "Approval requires a readable, non-empty diff." } }
                            }
                            div {
                                form.decision-actions method="post" action=(format!("{path}/changes")) {
                                    (reviewer_field(reviewer))
                                    div.field {
                                        label.label for="feedback" { "Feedback" }
                                        textarea.textarea id="feedback" name="feedback" rows="4" maxlength="4096" placeholder="Required when requesting changes" {}
                                    }
                                    div.review-buttons {
                                        button.btn type="submit" { "Request changes" }
                                        button.btn type="submit" formaction=(format!("{path}/approve")) data-variant="outline" disabled[!can_approve] {
                                            "Approve revision " (entry.number)
                                        }
                                    }
                                }
                            }
                        }
                    }
                    nav.card aria-labelledby="revision-history" {
                        header { h2 id="revision-history" { "Revision history" } }
                        div {
                            ol.version-list {
                                @for (index, item) in revision.history.iter().enumerate() {
                                    @let (label, variant) = status(&item.state, index == 0);
                                    li {
                                        div {
                                            @if item.id == id {
                                                span aria-current="page" { "Revision " (item.number) }
                                            } @else {
                                                a href=(format!("/revisions/{}", item.id)) { "Revision " (item.number) }
                                            }
                                            @if index == 0 { small.review-meta { "Latest" } }
                                        }
                                        span.badge data-variant=(variant) { (label) }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        false,
        "Change review",
    ))
}

fn short_sha(sha: &str) -> maud::Markup {
    html! { code title=(sha) { (sha.get(..8).unwrap_or(sha)) } }
}

pub(super) async fn approve(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Form(form): Form<ReviewForm>,
) -> Result<Redirect, WebError> {
    record(db, id, Decision::Approved, form.reviewer).await
}

pub(super) async fn request_changes(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Form(form): Form<ReviewForm>,
) -> Result<Redirect, WebError> {
    record(
        db,
        id,
        Decision::request_changes(&form.feedback)?,
        form.reviewer,
    )
    .await
}

async fn record(
    db: Store,
    id: i64,
    decision: Decision,
    reviewer: String,
) -> Result<Redirect, WebError> {
    db.run(move |conn| revisions::decide(conn, id, decision, &reviewer))
        .await?;
    Ok(Redirect::to(&format!("/revisions/{id}")))
}
