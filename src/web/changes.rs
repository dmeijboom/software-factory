use axum::extract::Query;

use super::{
    Extension, Form, Html, Path, Redirect, ReviewForm, RunTrace, State, WebError, html,
    review_layout, reviewer_field, run_facts,
};
use crate::{
    revisions::{self, Check, CheckStatus, Revision},
    store::{Decision, Error, REVIEW_STATES, Store},
};

#[derive(Default, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Tab {
    #[default]
    Checks,
    Changes,
}

#[derive(Default, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum MetaTab {
    #[default]
    Run,
    Snapshot,
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(super) struct ReviewQuery {
    tab: Tab,
    meta: MetaTab,
}

impl ReviewQuery {
    fn link(path: &str, tab: &Tab, meta: &MetaTab) -> String {
        match (tab, meta) {
            (Tab::Checks, MetaTab::Run) => path.to_owned(),
            (Tab::Changes, MetaTab::Run) => format!("{path}?tab=changes"),
            (Tab::Checks, MetaTab::Snapshot) => format!("{path}?meta=snapshot"),
            (Tab::Changes, MetaTab::Snapshot) => format!("{path}?tab=changes&meta=snapshot"),
        }
    }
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
    render(id, &revision, diff, reviewer.as_deref(), query)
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

pub(super) fn revision_summary(history: &[revisions::Entry]) -> maud::Markup {
    html! {
        @if let Some(latest) = history.first() {
            @let (label, variant) = status(&latest.state, true);
            div.revision-summary {
                div.revision-overview {
                    h2 { "Code review" }
                    span { "Revision " (latest.number) }
                    span.badge data-variant=(variant) { (label) }
                }
                a.btn href=(format!("/revisions/{}", latest.id)) data-size="sm" { "Review code" }
                (revision_history_disclosure(history))
            }
        }
    }
}

pub(crate) fn revision_history_disclosure(history: &[revisions::Entry]) -> maud::Markup {
    html! {
        @if history.len() > 1 {
            details.revision-disclosure {
                summary { "Revision history (" (history.len()) ")" }
                (history_list(history, None))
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

fn check_tag(tone: &str, label: &str) -> maud::Markup {
    html! { span.check-tag data-check-state=(tone) { (label) } }
}

fn check_results(checks: &[Check]) -> maud::Markup {
    let (mut passed, mut failed, mut skipped) = (0, 0, 0);
    for check in checks {
        match check.status {
            CheckStatus::Passed => passed += 1,
            CheckStatus::Failed => failed += 1,
            CheckStatus::Skipped => skipped += 1,
        }
    }
    let (tone, icon, summary) = match (failed, passed, skipped) {
        (1, _, _) => ("failed", "×", "1 check failed".to_owned()),
        (n, _, _) if n > 1 => ("failed", "×", format!("{n} checks failed")),
        (0, n, 0) if n > 0 => ("passed", "✓", "All checks passed".to_owned()),
        (0, 0, _) => ("skipped", "−", "All checks skipped".to_owned()),
        _ => ("passed", "✓", "No checks failed".to_owned()),
    };
    html! {
        section.card.check-card aria-labelledby="submitted-checks" {
            header { h2 id="submitted-checks" { "Submitted checks" } }
            div {
                @if checks.is_empty() {
                    p.check-empty.review-meta { "No checks were submitted for this revision." }
                } @else {
                    div.check-overview data-check-state=(tone) {
                        span.check-icon.check-overview-icon aria-hidden="true" { (icon) }
                        div {
                            p.check-headline { (summary) }
                            div.check-summary {
                                @if failed > 0 { (check_tag("failed", &format!("{failed} failed"))) }
                                @if passed > 0 { (check_tag("passed", &format!("{passed} passed"))) }
                                @if skipped > 0 { (check_tag("skipped", &format!("{skipped} skipped"))) }
                            }
                        }
                    }
                    ul.check-rows aria-label="Check results" {
                        @for check in checks {
                            @let (status, icon, key) = match check.status {
                                CheckStatus::Passed => ("Passed", "✓", "passed"),
                                CheckStatus::Failed => ("Failed", "×", "failed"),
                                CheckStatus::Skipped => ("Skipped", "−", "skipped"),
                            };
                            li.check-row {
                                span.check-icon data-check-state=(key) aria-hidden="true" { (icon) }
                                div.check-description {
                                    strong { (check.name) }
                                    @if let Some(details) = &check.details { p.review-meta { (details) } }
                                }
                                (check_tag(key, status))
                            }
                        }
                    }
                }
            }
        }
    }
}

fn agent_results(runs: &[crate::agent_runs::Run], url: &str) -> maud::Markup {
    html! {
        @if !runs.is_empty() {
            section.card aria-label="Automated agent runs" {
                header {
                    h2 { "Agent runs" }
                    p { "Advisory findings. The review decision is yours." }
                    @if runs.iter().any(|run| matches!(run.state.as_str(), "queued" | "running")) {
                        a.btn data-variant="outline" data-size="sm" href=(url) { "Refresh status" }
                    }
                }
                ul.check-rows {
                    @for run in runs {
                        @let label = match run.state.as_str() {
                            "queued" => "Queued", "running" => "Running", "completed" => "Completed",
                            "errored" => "Errored", _ => "Unknown",
                        };
                        li.check-row {
                            span aria-hidden="true" {}
                            div.check-description {
                                strong { (run.agent) }
                                p.review-meta { (run.model) }
                                @if let Some(error) = &run.error { p { (error) } }
                                @if run.state == "completed" && run.findings.is_empty() { p { "No findings reported." } }
                                @if !run.findings.is_empty() {
                                    ul {
                                        @for finding in &run.findings {
                                            li {
                                                strong { (finding.severity.label()) ": " (finding.title) }
                                                @if let Some(path) = &finding.path {
                                                    p.review-meta { (path) @if let Some(line) = finding.line { ":" (line) } }
                                                }
                                                @if let Some(adr) = &finding.adr { p.review-meta { "ADR: " (adr) } }
                                                p { (finding.evidence) }
                                            }
                                        }
                                    }
                                }
                            }
                            span.badge data-variant="outline" { (label) }
                        }
                    }
                }
            }
        }
    }
}

fn render(
    id: i64,
    revision: &Revision,
    diff: Result<String, &str>,
    reviewer: Option<&str>,
    query: ReviewQuery,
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
            section.run-trace aria-label="Revision information" {
                nav.review-tabs.meta-tabs aria-label="Revision metadata" {
                    a href=(ReviewQuery::link(&path, &query.tab, &MetaTab::Run)) aria-current=[(query.meta == MetaTab::Run).then_some("page")] { "Run" }
                    a href=(ReviewQuery::link(&path, &query.tab, &MetaTab::Snapshot)) aria-current=[(query.meta == MetaTab::Snapshot).then_some("page")] { "Snapshot" }
                }
                @if query.meta == MetaTab::Snapshot {
                    (snapshot_bar(revision, patch.as_ref()))
                } @else if revision.run.agent.is_some() {
                    (run_facts(RunTrace {
                        requester: revision.run.requester.as_ref(), agent: revision.run.agent.as_ref(),
                        mcp_client: revision.run.mcp_client.as_ref(), submitted_by: None,
                        reviewed_by: revision.reviewed_by.as_deref(), submitted_at: &revision.submitted_at,
                    }))
                } @else {
                    p.run-facts.review-meta { "No run provenance was recorded for this revision." }
                }
            }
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
                        a href=(ReviewQuery::link(&path, &Tab::Checks, &query.meta)) aria-current=[(query.tab == Tab::Checks).then_some("page")] {
                            "Checks"
                            span.badge data-variant="outline" { (revision.checks.len() + revision.agent_runs.len()) }
                        }
                        a href=(ReviewQuery::link(&path, &Tab::Changes, &query.meta)) aria-current=[(query.tab == Tab::Changes).then_some("page")] {
                            "Changes"
                        }
                    }
                    @if query.tab == Tab::Changes {
                        @if let Some(patch) = &patch {
                            div.diff-body { (patch.render()) }
                        } @else if let Err(message) = diff {
                            p.review-meta role="status" { (message) }
                        } @else {
                            p.review-meta { "No changes between the recorded base and head." }
                        }
                    } @else {
                        (check_results(&revision.checks))
                        (agent_results(&revision.agent_runs, &ReviewQuery::link(&path, &Tab::Checks, &query.meta)))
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
