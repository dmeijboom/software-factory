use axum::extract::Query;

use super::{
    Extension, Form, Html, MISSING_REVIEWER, Path, Redirect, ReviewForm, RunTrace, State, WebError,
    html, review_layout, review_tab, reviewer_identity, run_facts,
};
use crate::{
    checks::{Check, Status},
    revisions::{self, Revision},
    store::{Decision, Error, REVIEW_STATES, Store},
};

#[derive(Default, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Tab {
    #[default]
    Checks,
    Changes,
    Verification,
}

#[derive(Default, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum MetaTab {
    #[default]
    Run,
    Snapshot,
}

#[derive(Clone, Copy, Default, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Comparison {
    #[default]
    Previous,
    All,
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(super) struct ReviewQuery {
    tab: Tab,
    meta: MetaTab,
    comparison: Comparison,
}

impl ReviewQuery {
    fn link(path: &str, tab: &Tab, meta: &MetaTab, comparison: Comparison) -> String {
        let mut params = Vec::new();
        match tab {
            Tab::Checks => {}
            Tab::Changes => params.push("tab=changes"),
            Tab::Verification => params.push("tab=verification"),
        }
        if *meta == MetaTab::Snapshot {
            params.push("meta=snapshot");
        }
        if *tab == Tab::Changes && comparison == Comparison::All {
            params.push("comparison=all");
        }
        if params.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{}", params.join("&"))
        }
    }
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(super) struct PatchQuery {
    comparison: Option<Comparison>,
}

pub(super) async fn review(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
    Query(query): Query<ReviewQuery>,
) -> Result<Html<String>, WebError> {
    let (show_changes, show_checks, show_snapshot) = (
        query.tab == Tab::Changes,
        query.tab == Tab::Checks,
        query.meta == MetaTab::Snapshot,
    );
    let comparison = query.comparison;
    let (revision, diff, snapshot_diff, can_approve) = db
        .run(move |conn| {
            let tx = conn.transaction()?;
            let revision = revisions::get(&tx, id)?;
            tx.commit()?;
            let can_approve = revision.has_changes() == Ok(true);
            let needs_preview = show_changes
                || show_snapshot
                || (show_checks
                    && revision
                        .checks
                        .iter()
                        .any(|check| check.findings.iter().any(|finding| finding.path.is_some())));
            let previous = (show_changes && comparison == Comparison::Previous)
                .then(|| revision.previous(id))
                .flatten();
            let base = previous.map_or(revision.base_sha.as_str(), |entry| &entry.head_sha);
            let diff = needs_preview.then(|| revision.preview(base, show_changes));
            let snapshot_diff = (show_snapshot && previous.is_some())
                .then(|| revision.preview(&revision.base_sha, false));
            Ok((revision, diff, snapshot_diff, can_approve))
        })
        .await?;
    render(
        id,
        &revision,
        diff,
        snapshot_diff,
        can_approve,
        reviewer.is_some(),
        query,
    )
}

pub(super) async fn download_patch(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Query(query): Query<PatchQuery>,
) -> Result<axum::response::Response, WebError> {
    use axum::{body::Body, http::header, response::IntoResponse};
    let file = db
        .run(move |conn| {
            let revision = revisions::get(conn, id)?;
            let previous = (query.comparison == Some(Comparison::Previous))
                .then(|| revision.previous(id))
                .flatten();
            let base = previous.map_or(revision.base_sha.as_str(), |entry| &entry.head_sha);
            crate::git::review_patch(&revision.root, base, &revision.head_sha)
                .map_err(Error::Conflict)
        })
        .await?;
    let bytes = tokio_util::io::ReaderStream::new(tokio::fs::File::from_std(file));
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=revision-{id}.patch"),
            ),
        ],
        Body::from_stream(bytes),
    )
        .into_response())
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

fn revision_history_disclosure(history: &[revisions::Entry]) -> maud::Markup {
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
        ol.version-list data-history="Revision history" {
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

pub(super) fn check_results(
    checks: &[Check],
    refresh: &str,
    patch: Option<(&str, &super::diff::Patch<'_>)>,
) -> maud::Markup {
    let pending = checks.iter().filter(|check| check.status.pending()).count();
    let total = |status| checks.iter().filter(|check| check.status == status).count();
    html! {
        section.card.check-card aria-labelledby="check-results" {
            header {
                h2 id="check-results" { "Check results" }
                @if !checks.is_empty() {
                    div.check-summary {
                        @for (status, tone) in [(Status::Failed, "failed"), (Status::Passed, "passed"), (Status::Skipped, "skipped"), (Status::Errored, "failed")] {
                            @let count = total(status);
                            @if count > 0 { (check_tag(tone, &format!("{count} {}", status.as_str()))) }
                        }
                        @if pending > 0 { (check_tag("advisory", &format!("{pending} pending"))) }
                    }
                }
                @if pending > 0 {
                    a.card-action.btn data-variant="outline" data-size="sm" href=(refresh) { "Refresh status" }
                }
            }
            div {
                @if checks.is_empty() {
                    p.check-empty.review-meta { "No checks for this review." }
                } @else {
                    ul.check-rows {
                        @for check in checks { (agent_check(check, patch)) }
                    }
                }
            }
        }
    }
}

fn verification(revision: &Revision) -> maud::Markup {
    html! {
        section.card id="verification" aria-labelledby="verification-heading" {
            header {
                h2 id="verification-heading" { "Verification" }
                p { "Reported by the submitter, not run by Software Factory." }
            }
            div {
                @if let Some(verification) = revision.verification() {
                    div.verification-note { (crate::markdown::render_note(&verification.note)) }
                    @if !verification.earlier_revisions.is_empty() {
                        p { "Earlier evidence:" }
                        ul {
                            @for id in verification.earlier_revisions {
                                @if let Some(entry) = revision.history.iter().find(|entry| entry.id == id) {
                                    li { a href=(format!("/revisions/{id}?tab=verification#verification")) { "Revision " (entry.number) } }
                                }
                            }
                        }
                    }
                } @else {
                    p.review-meta { "No verification note was submitted." }
                }
            }
        }
    }
}

fn finding_breakdown(findings: &[crate::checks::Finding]) -> String {
    use crate::checks::Severity;
    [
        Severity::Critical,
        Severity::High,
        Severity::Medium,
        Severity::Low,
        Severity::Info,
    ]
    .iter()
    .filter_map(|severity| {
        let count = findings
            .iter()
            .filter(|finding| &finding.severity == severity)
            .count();
        (count > 0).then(|| format!("{count} {}", severity.label().to_ascii_lowercase()))
    })
    .collect::<Vec<_>>()
    .join(" · ")
}

fn check_badge(status: Status) -> (&'static str, &'static str) {
    match status {
        Status::Queued => ("advisory", "Queued"),
        Status::Running => ("advisory", "Running"),
        Status::Passed => ("passed", "Passed"),
        Status::Failed => ("failed", "Failed"),
        Status::Skipped => ("skipped", "Skipped"),
        Status::Errored => ("failed", "Errored"),
    }
}

fn agent_check(check: &Check, patch: Option<(&str, &super::diff::Patch<'_>)>) -> maud::Markup {
    let (tone, label) = check_badge(check.status);
    let result = match check.findings.len() {
        0 => label.to_owned(),
        1 => format!("{label} · 1 finding"),
        n => format!("{label} · {n} findings"),
    };
    html! {
        li {
            details.agent-check {
                summary.check-row {
                    span.check-chevron aria-hidden="true" {}
                    span.check-description {
                        strong { (check.name) }
                        span.review-meta.check-source { "Agent · Advisory" }
                        @if let Some(summary) = &check.details {
                            span.check-outcome { (summary) }
                        } @else if !check.findings.is_empty() {
                            span.check-outcome { (finding_breakdown(&check.findings)) }
                        }
                    }
                    (check_tag(tone, &result))
                }
                div.agent-check-details {
                    @if let Some(error) = &check.error { p { (error) } }
                    @if check.status == Status::Passed { p { "The reviewer reported no findings." } }
                    @if !check.findings.is_empty() {
                        ul.agent-findings {
                            @for finding in &check.findings {
                                li {
                                    div.agent-finding-heading {
                                        strong { (finding.title) }
                                        (check_tag("advisory", finding.severity.label()))
                                    }
                                    @if let Some(path) = &finding.path {
                                        @let location = finding.line.map_or_else(|| path.clone(), |line| format!("{path}:{line}"));
                                        p.review-meta {
                                            @if let Some(href) = patch.and_then(|(changes, patch)| patch.file_anchor(path).map(|file| format!("{changes}#{file}"))) {
                                                a href=(href) { (location) }
                                            } @else { (location) }
                                        }
                                    }
                                    @if let Some(adr) = &finding.adr { p.review-meta { "ADR: " (adr) } }
                                    div.finding-evidence { (crate::markdown::render_note(&finding.evidence)) }
                                }
                            }
                        }
                    }
                    dl.agent-check-meta.review-meta {
                        @if let Some(model) = &check.model { div { dt { "Model" } dd { (model) } } }
                        div { dt { "Status" } dd { (check.status.as_str()) } }
                    }
                }
            }
        }
    }
}

fn render(
    id: i64,
    revision: &Revision,
    diff: Option<Result<crate::git::ReviewPreview, &str>>,
    snapshot_diff: Option<Result<crate::git::ReviewPreview, &str>>,
    can_approve: bool,
    has_reviewer: bool,
    query: ReviewQuery,
) -> Result<Html<String>, WebError> {
    let entry = revision
        .history
        .iter()
        .find(|entry| entry.id == id)
        .ok_or(Error::NotFound)?;
    let latest = revision.history.first().is_some_and(|entry| entry.id == id);
    let plan = revision.plan.as_ref();
    let superseded_plan = plan.filter(|plan| plan.version != plan.current_version);
    let (label, variant) = status(&entry.state, latest && superseded_plan.is_none());
    let adoption = revision.adoption.as_ref();
    let title = adoption
        .map(|source| source.title.as_str())
        .or_else(|| {
            let plan = plan?;
            plan.kaneo
                .title
                .as_deref()
                .or(plan.kaneo.ticket_key.as_deref())
        })
        .unwrap_or(&revision.ticket_id);
    let path = format!("/revisions/{id}");
    let patch = diff
        .as_ref()
        .and_then(|diff| diff.as_ref().ok())
        .filter(|preview| !preview.files.is_empty())
        .map(super::diff::Patch::from_preview);
    let snapshot_patch = match &snapshot_diff {
        Some(diff) => diff
            .as_ref()
            .ok()
            .filter(|preview| !preview.files.is_empty())
            .map(super::diff::Patch::from_preview),
        None => None,
    };
    let previous = revision.previous(id);
    let incremental = previous.is_some() && query.comparison == Comparison::Previous;
    let download = if incremental {
        format!("{path}/patch?comparison=previous")
    } else {
        format!("{path}/patch")
    };
    let link = |tab, meta| ReviewQuery::link(&path, tab, meta, query.comparison);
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
                    @if let Some(source) = adoption {
                        span.badge data-variant="outline" { "Adopted from GitHub" }
                        a href=(&source.pr_url) { "Original PR" }
                        @let key = source.kaneo.ticket_key.as_deref().unwrap_or(&revision.ticket_id);
                        @if let Some(url) = &source.kaneo.url {
                            a href=(url) { (key) }
                        } @else { span { (key) } }
                    } @else if let Some(plan) = plan {
                        a href=(format!("/reviews/{}", plan.version)) { "Plan version " (plan.number) }
                    }
                    (super::repository_link(&crate::git::repository(&revision.repo)))
                }
            }
            @if let Some(source) = adoption {
                (adoption_summary(source, revision, entry, label))
            } @else {
            section.run-trace aria-label="Revision information" {
                nav.review-tabs.meta-tabs aria-label="Revision metadata" {
                    a href=(link(&query.tab, &MetaTab::Run)) aria-current=[(query.meta == MetaTab::Run).then_some("page")] { "Run" }
                    a href=(link(&query.tab, &MetaTab::Snapshot)) aria-current=[(query.meta == MetaTab::Snapshot).then_some("page")] { "Snapshot" }
                }
                @if query.meta == MetaTab::Snapshot {
                    (snapshot_bar(revision, if snapshot_diff.is_some() { snapshot_patch.as_ref() } else { patch.as_ref() }))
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
            }
            @if let Some(plan) = superseded_plan {
                section.card.notice aria-label="Superseded plan" {
                    header {
                        h2 { "A newer plan supersedes this review" }
                        p { "This revision is read-only. It was submitted for plan version " (plan.number) "." }
                        a.card-action.btn data-variant="outline" data-size="sm" href=(format!("/reviews/{}", plan.current_version)) { "Open current plan" }
                    }
                }
            } @else if !latest || (entry.state == "pending" && !revision.can_decide(id)) {
                section.card.notice {
                    header {
                        h2 { "This revision is read-only" }
                        p { "Only the latest pending revision can receive a decision." }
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
                        (review_tab("Checks", &link(&Tab::Checks, &query.meta), query.tab == Tab::Checks, Some(revision.checks.len())))
                        (review_tab("Verification", &link(&Tab::Verification, &query.meta), query.tab == Tab::Verification, None))
                        (review_tab("Changes", &link(&Tab::Changes, &query.meta), query.tab == Tab::Changes, None))
                    }
                    @if query.tab == Tab::Changes {
                        @if let Some(previous) = previous {
                            nav.review-tabs aria-label="Compare changes" {
                                a href=(ReviewQuery::link(&path, &Tab::Changes, &query.meta, Comparison::Previous)) aria-current=[incremental.then_some("page")] { "Since revision " (previous.number) }
                                a href=(ReviewQuery::link(&path, &Tab::Changes, &query.meta, Comparison::All)) aria-current=[(!incremental).then_some("page")] { "All changes against target branch" }
                            }
                        }
                        @if patch.is_some() {
                            a.btn.patch-download data-variant="outline" data-size="sm" href=(download) { "Download patch" }
                        }
                        @if let Some(patch) = &patch {
                            div.diff-body { (patch.render(Some(&download))) }
                        } @else if let Some(Err(message)) = diff {
                            p.review-meta role="status" { (message) }
                        } @else if incremental {
                            p.review-meta { "No changes since the previous revision." }
                        } @else {
                            p.review-meta { "No changes between the recorded base and head." }
                        }
                    } @else if query.tab == Tab::Verification {
                        (verification(revision))
                    } @else {
                        @let changes = ReviewQuery::link(&path, &Tab::Changes, &query.meta, if previous.is_some() { Comparison::All } else { Comparison::Previous });
                        (check_results(&revision.checks, &link(&Tab::Checks, &query.meta), patch.as_ref().map(|patch| (changes.as_str(), patch))))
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
                                @if !has_reviewer { p { (MISSING_REVIEWER) } }
                                @if !can_approve { p { "Approval requires readable Git snapshots with changes." } }
                            }
                            div {
                                form.decision-actions method="post" action=(format!("{path}/changes")) {
                                    div.field {
                                        label.label for="feedback" { "Feedback" }
                                        textarea.textarea id="feedback" name="feedback" rows="4" maxlength="4096" placeholder="Required when requesting changes" {}
                                    }
                                    div.review-buttons {
                                        button.btn type="submit" disabled[!has_reviewer] { "Request changes" }
                                        button.btn type="submit" formaction=(format!("{path}/approve")) data-variant="outline" disabled[!can_approve || !has_reviewer] {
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

fn adoption_summary(
    source: &crate::adoption::Source,
    revision: &Revision,
    entry: &revisions::Entry,
    label: &str,
) -> maud::Markup {
    let ticket = source
        .kaneo
        .ticket_key
        .as_deref()
        .unwrap_or(&revision.ticket_id);
    let ticket_url = source
        .kaneo
        .url
        .as_deref()
        .map_or_else(String::new, |url| format!(" ({url})"));
    let mut markdown = format!(
        "### Software Factory — adopted PR, revision {}\n\n- PR: {}\n- Ticket: {ticket}{ticket_url}\n- PR head: `{}`\n- Factory decision: {label}\n\n{}\n",
        entry.number,
        source.pr_url,
        revision.head_sha,
        source.summary.trim(),
    );
    if let Some(feedback) = &revision.feedback {
        markdown.push_str("\n#### Factory review feedback\n\n");
        markdown.push_str(feedback);
        markdown.push('\n');
    }
    html! {
        section.card aria-labelledby="adoption-summary" {
            header {
                h2 id="adoption-summary" { "Adopted PR summary" }
                p { "Reconstructed from the PR and ticket for commit " (short_sha(&revision.head_sha)) ". No Factory plan was created." }
            }
            div {
                div.verification-note { (crate::markdown::render_note(&source.summary)) }
                details {
                    summary { "GitHub comment preview" }
                    textarea.textarea id="github-summary" aria-label="GitHub summary Markdown" readonly rows="8" { "\n" (markdown) }
                }
                button.btn type="button" data-copy="github-summary" { "Copy GitHub summary" }
                span.review-meta role="status" {}
            }
        }
        details.run-trace {
            summary { "Git snapshot" }
            (snapshot_bar(revision, None))
        }
    }
}

fn short_sha(sha: &str) -> maud::Markup {
    html! { code title=(sha) { (sha.get(..8).unwrap_or(sha)) } }
}

pub(super) async fn approve(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
) -> Result<Redirect, WebError> {
    record(db, id, Decision::Approved, reviewer_identity(reviewer)?).await
}

pub(super) async fn request_changes(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
    Form(form): Form<ReviewForm>,
) -> Result<Redirect, WebError> {
    record(
        db,
        id,
        Decision::request_changes(&form.feedback)?,
        reviewer_identity(reviewer)?,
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
