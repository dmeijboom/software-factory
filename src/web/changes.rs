use axum::extract::Query;

use super::{
    Extension, Form, Html, Path, Redirect, ReviewForm, State, WebError, html, review_layout,
    reviewer_field,
};
use crate::{
    revisions::{self, CheckResult, CheckStatus, Revision},
    store::{Decision, Error, REVIEW_STATES, Store},
};

#[derive(Default, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Tab {
    #[default]
    Changes,
    Checks,
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(super) struct ReviewQuery {
    tab: Tab,
}

pub(super) async fn review(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
    Query(query): Query<ReviewQuery>,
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
    render(id, &revision, diff, reviewer.as_deref(), query.tab)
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

pub(crate) fn revision_summary(history: &[revisions::Entry], prominent: bool) -> maud::Markup {
    html! {
        @if let Some(latest) = history.first() {
            @let (label, variant) = status(&latest.state, true);
            div.revision-summary {
                div.revision-overview {
                    @if prominent { h2 { "Code review" } }
                    span { "Revision " (latest.number) }
                    span.badge data-variant=(variant) { (label) }
                }
                a.btn href=(format!("/revisions/{}", latest.id)) data-variant=[(!prominent).then_some("outline")] data-size="sm" { "Review code" }
                @if history.len() > 1 {
                    details.revision-disclosure {
                        summary { "Revision history (" (history.len()) ")" }
                        (history_list(history, None))
                    }
                }
            }
        }
    }
}

fn history_list(history: &[revisions::Entry], selected: Option<i64>) -> maud::Markup {
    html! {
        ol.version-list {
            @for (index, item) in history.iter().enumerate() {
                @let (label, variant) = status(&item.state, index == 0);
                li {
                    div {
                        @if selected == Some(item.id) {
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

fn snapshot_bar(revision: &Revision, patch: Option<&super::diff::Patch<'_>>) -> maud::Markup {
    let target = revision
        .target_branch
        .strip_prefix("refs/remotes/")
        .or_else(|| revision.target_branch.strip_prefix("refs/heads/"))
        .unwrap_or(&revision.target_branch);
    html! {
        section.run-trace aria-label="Revision information" {
            dl.run-facts {
                div { dt { "Source branch" } dd { code { (revision.source_branch.as_deref().unwrap_or("Detached HEAD")) } } }
                div { dt { "Target branch" } dd { code title=(&revision.target_branch) { (target) } " @ " (short_sha(&revision.target_sha)) } }
                div { dt { "Reviewed range" } dd { (short_sha(&revision.base_sha)) " → " (short_sha(&revision.head_sha)) } }
                @if let Some(patch) = patch { div { dt { "Changes" } dd { (patch.summary()) } } }
            }
            dl.run-context {
                div { dt { "Submitted" } dd { (revision.submitted_at) " UTC" } }
                @if let Some(by) = &revision.reviewed_by { div { dt { "Reviewer" } dd { (by) } } }
            }
        }
    }
}

fn check_results(raw: &str, checks: Option<&[CheckResult]>) -> maud::Markup {
    let (mut passed, mut failed, mut skipped, mut legacy) = (0, 0, 0, 0);
    for result in checks.unwrap_or_default() {
        match result {
            CheckResult::Structured(check) => match check.status {
                CheckStatus::Passed => passed += 1,
                CheckStatus::Failed => failed += 1,
                CheckStatus::Skipped => skipped += 1,
            },
            CheckResult::Legacy(_) => legacy += 1,
        }
    }
    html! {
        section.card.check-card aria-labelledby="submitted-checks" {
            header {
                h2 id="submitted-checks" { "Submitted checks" }
                @if passed + failed + skipped + legacy > 0 {
                    p.check-summary {
                        @if failed > 0 { span { (failed) " failed" } }
                        @if passed > 0 { span { (passed) " passed" } }
                        @if skipped > 0 { span { (skipped) " skipped" } }
                        @if legacy > 0 { span { (legacy) " unclassified" } }
                    }
                }
            }
            @match checks {
                Some([]) => { div.review-meta { "No check results submitted." } }
                Some(items) => {
                    ul.check-rows {
                        @for item in items {
                            @match item {
                                CheckResult::Structured(check) => {
                                    @let (status, icon, key) = match check.status {
                                        CheckStatus::Passed => ("Passed", "✓", "passed"),
                                        CheckStatus::Failed => ("Failed", "×", "failed"),
                                        CheckStatus::Skipped => ("Skipped", "−", "skipped"),
                                    };
                                    li.check-row {
                                        span.check-icon data-status=(key) aria-hidden="true" { (icon) }
                                        div.check-description {
                                            strong { (check.name) }
                                            @if let Some(details) = &check.details { p.review-meta { (details) } }
                                        }
                                        span.review-meta.check-status { (status) }
                                    }
                                }
                                CheckResult::Legacy(text) => {
                                    li.check-row {
                                        span.check-icon aria-hidden="true" { "?" }
                                        div.check-description { (text) }
                                        span.review-meta.check-status { "Unclassified" }
                                    }
                                }
                            }
                        }
                    }
                }
                None => { div { pre.check-description { (raw) } } }
            }
        }
    }
}

fn render(
    id: i64,
    revision: &Revision,
    diff: Result<String, &str>,
    reviewer: Option<&str>,
    tab: Tab,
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
    let patch = diff
        .as_ref()
        .ok()
        .filter(|text| !text.is_empty())
        .map(|text| super::diff::Patch::parse(text));
    let can_approve = patch.is_some();
    let checks = serde_json::from_str::<Vec<CheckResult>>(&revision.checks_json).ok();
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
                }
            }
            (snapshot_bar(revision, patch.as_ref()))
            @if !latest || (entry.state == "pending" && !revision.can_decide(id)) {
                section.card.notice {
                    header {
                        h2 { "This revision is read-only" }
                        p { "Only the latest revision of the current approved plan can receive a decision." }
                        @if !latest {
                            @if let Some(current) = revision.history.first() {
                                a.card-action.btn data-variant="outline" data-size="sm" href=(format!("/revisions/{}", current.id)) { "Open latest revision" }
                            }
                        }
                    }
                }
            }
            div.review-grid {
                div.review-content {
                    nav.review-tabs aria-label="Revision content" {
                        a href=(&path) aria-current=[(tab == Tab::Changes).then_some("page")] { "Changes" }
                        a href=(format!("{path}?tab=checks")) aria-current=[(tab == Tab::Checks).then_some("page")] {
                            "Checks"
                            @if let Some(checks) = &checks { span.badge data-variant="outline" { (checks.len()) } }
                        }
                    }
                    @if tab == Tab::Changes {
                        section.card aria-labelledby="git-diff" {
                            header { h2 id="git-diff" { "Git diff" } }
                            div {
                                @if let Some(patch) = &patch {
                                    details.diff-disclosure {
                                        summary.btn { span.diff-label-closed { "View diff" } span.diff-label-open { "Hide diff" } }
                                        div.diff-body { (patch.render()) }
                                    }
                                } @else if let Err(message) = diff {
                                    p role="status" { (message) }
                                } @else {
                                    p { "No changes between the recorded base and head." }
                                }
                            }
                        }
                    } @else {
                        (check_results(&revision.checks_json, checks.as_deref()))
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
                        div { (history_list(&revision.history, Some(id))) }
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
