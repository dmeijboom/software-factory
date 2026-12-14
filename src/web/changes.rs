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
    #[serde(alias = "verification", alias = "checks")]
    Overview,
    Revisions,
    Changes,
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
    comparison: Comparison,
}

impl ReviewQuery {
    fn link(path: &str, tab: &Tab, comparison: Comparison) -> String {
        let tab = match tab {
            Tab::Overview => "overview",
            Tab::Revisions => "revisions",
            Tab::Changes => "changes",
        };
        let range = if comparison == Comparison::All {
            "&comparison=all"
        } else {
            ""
        };
        format!("{path}?tab={tab}{range}")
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
    let show_changes = query.tab == Tab::Changes;
    let show_overview = query.tab == Tab::Overview;
    let show_history = query.tab == Tab::Revisions;
    let comparison = query.comparison;
    let (revision, diff, can_approve, comments, history) = db
        .run(move |conn| {
            let tx = conn.transaction()?;
            let revision = revisions::get(&tx, id)?;
            let comments = if show_overview {
                revisions::comments(&tx, id)?
            } else {
                Vec::new()
            };
            tx.commit()?;
            let can_approve = revision.has_changes() == Ok(true);
            let needs_preview = show_changes
                || show_overview
                    && revision
                        .checks
                        .iter()
                        .any(|check| check.findings.iter().any(|finding| finding.path.is_some()));
            let previous = (show_changes && comparison == Comparison::Previous)
                .then(|| revision.previous(id))
                .flatten();
            let base = previous.map_or(revision.base_sha.as_str(), |entry| &entry.head_sha);
            let diff = needs_preview.then(|| revision.preview(base, show_changes));
            let history = show_history.then(|| commit_history(&revision, id));
            Ok((revision, diff, can_approve, comments, history))
        })
        .await?;
    render(
        id,
        &revision,
        &comments,
        history,
        diff,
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

fn commit_history(revision: &Revision, selected: i64) -> maud::Markup {
    let subjects = crate::git::commit_subjects(
        &revision.root,
        revision
            .history
            .iter()
            .filter(|e| e.title.is_none())
            .map(|e| e.head_sha.as_str()),
    );
    html! {
        ol.commit-history data-history="Revision history" data-page-size="10" {
            @for (i, entry) in revision.history.iter().enumerate() {
                @let (label, variant) = status(&entry.state, i == 0);
                li {
                    div {
                        a.commit-subject href=(format!("/revisions/{}", entry.id)) aria-current=[(entry.id == selected).then_some("page")] { (entry.title.as_deref().or_else(|| subjects.get(&entry.head_sha).map(String::as_str)).unwrap_or("Commit message unavailable")) }
                        div.commit-meta.review-meta {
                            span { "Submitted " (super::timestamp(&entry.submitted_at)) }
                            span { "r" (entry.number) }
                            (super::commit_chip(&entry.head_sha))
                        }
                    }
                    span.badge data-variant=(variant) { (label) }
                }
            }
        }
    }
}

fn snapshot_bar(revision: &Revision) -> maud::Markup {
    let target = revision
        .target_branch
        .strip_prefix("refs/remotes/")
        .or_else(|| revision.target_branch.strip_prefix("refs/heads/"))
        .unwrap_or(&revision.target_branch);
    html! {
            dl.run-facts {
                div { dt { "Source branch" } dd { code { (revision.source_branch.as_deref().unwrap_or("Detached HEAD")) } } }
                div { dt { "Target branch" } dd { code title=(&revision.target_branch) { (target) } " @ " (super::commit_chip(&revision.target_sha)) } }
                div { dt { "Reviewed range" } dd { (super::commit_chip(&revision.base_sha)) " → " (super::commit_chip(&revision.head_sha)) } }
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
    let mut ordered: Vec<_> = checks.iter().collect();
    ordered.sort_by_key(|check| match check.status {
        Status::Failed | Status::Errored => 0,
        Status::Running | Status::Queued => 1,
        Status::Passed | Status::Skipped => 2,
    });
    let headline = if total(Status::Failed) + total(Status::Errored) > 0 {
        "Checks need attention"
    } else if pending > 0 {
        "Checks in progress"
    } else if !checks.is_empty() && total(Status::Passed) == checks.len() {
        "All checks passed"
    } else {
        "Check results"
    };
    html! {
        section.card.check-card aria-labelledby="check-results" {
            header {
                p.check-eyebrow { "Automated checks" }
                h2 id="check-results" { (headline) }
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
                        @for check in ordered { (agent_check(check, patch)) }
                    }
                }
            }
        }
    }
}

enum CommentAuthor<'a> {
    Agent(&'a str),
    Reviewer(&'a str),
}

fn comment(
    id: &str,
    author: CommentAuthor<'_>,
    at: &str,
    body: &str,
    links: maud::Markup,
) -> maud::Markup {
    let (name, icon, label) = match author {
        CommentAuthor::Agent(client) => {
            let harness = crate::harness::Harness::from_client(client);
            (harness.name, harness.icon(), "Agent comment")
        }
        CommentAuthor::Reviewer(name) => (
            name,
            html! {
                span.reviewer-icon aria-hidden="true" {
                    svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" {
                        circle cx="12" cy="8" r="3.5" {} path d="M4.5 20c0-4 3.4-6.5 7.5-6.5s7.5 2.5 7.5 6.5" {}
                    }
                }
            },
            "Reviewer comment",
        ),
    };
    html! {
        article.evidence-comment id=(id) aria-label=(label) {
            div.comment-avatar { (icon) }
            div.comment-bubble {
                header { strong { (name) } span { "commented · " (super::timestamp(at)) } }
                div.verification-note { (crate::markdown::render_note(body)) }
                (links)
            }
        }
    }
}

fn verification(revision: &Revision) -> maud::Markup {
    html! {
        @if let Some(verification) = revision.verification() {
            (comment("verification", CommentAuthor::Agent(revision.run.agent.as_ref().map_or("Submitting agent", |agent| &agent.name)), &revision.submitted_at, &verification.note, html! {
                    @if !verification.earlier_revisions.is_empty() {
                        p { "Earlier evidence:" }
                        ul {
                            @for id in verification.earlier_revisions {
                                @if let Some(entry) = revision.history.iter().find(|entry| entry.id == id) {
                                    li { a href=(format!("/revisions/{id}?tab=overview#verification")) { "Revision " (entry.number) } }
                                }
                            }
                        }
                    }
            }))
        }
    }
}

fn discussion(revision: &Revision, comments: &[revisions::Comment]) -> maud::Markup {
    let mut thread: Vec<_> = comments
        .iter()
        .map(|item| {
            (
                item.created_at.as_str(),
                format!("comment-{}", item.id),
                CommentAuthor::Agent(&item.author),
                item.body.as_str(),
            )
        })
        .collect();
    if let (Some(by), Some(at), Some(body)) = (
        &revision.reviewed_by,
        &revision.decided_at,
        &revision.feedback,
    ) {
        thread.push((
            at,
            "reviewer-feedback".into(),
            CommentAuthor::Reviewer(by),
            body,
        ));
    }
    thread.sort_by_key(|(at, ..)| *at);
    html! { @for (at, id, author, body) in thread { (comment(&id, author, at, body, html! {})) } }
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
    let name = match check.name.as_str() {
        "builtin:language-go" => "Go review",
        "builtin:language-rust" => "Rust review",
        "builtin:language-javascript" => "JavaScript review",
        "builtin:plan-alignment" => "Plan alignment",
        name => name,
    };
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
                        strong { (name) }
                    }
                    (check_tag(tone, &result))
                    div.check-excerpt {
                        @if let Some(summary) = &check.details {
                            span.check-outcome { (summary) }
                        } @else if !check.findings.is_empty() {
                            span.check-outcome { (finding_breakdown(&check.findings)) }
                        }
                    }
                }
                div.agent-check-details {
                    @if let Some(error) = &check.error { p { (error) } }
                    @if check.status == Status::Passed && check.findings.is_empty() { p { "The reviewer reported no findings." } }
                    @if !check.findings.is_empty() {
                        ul.agent-findings {
                            @for finding in &check.findings {
                                li {
                                    div.agent-finding-heading {
                                        strong { (finding.title) }
                                        span.finding-severity { (finding.severity.label()) @if finding.severity != crate::checks::Severity::Info { " severity" } }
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
                    @let harness = crate::harness::Harness::from_client("pi");
                    dl.check-attribution aria-label="Check provenance" {
                        div { dt { "Harness" } dd.check-harness { (harness.icon()) (harness.name) } }
                        div { dt { "Model" } dd { code { (check.model.as_deref().unwrap_or("Not recorded")) } } }
                        div { dt { "Profile" } dd { code { (check.name) } } }
                    }

                }
            }
        }
    }
}

fn render(
    id: i64,
    revision: &Revision,
    comments: &[revisions::Comment],
    history: Option<maud::Markup>,
    diff: Option<Result<crate::git::ReviewPreview, &str>>,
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
    let previous = revision.previous(id);
    let incremental = previous.is_some() && query.comparison == Comparison::Previous;
    let download = if incremental {
        format!("{path}/patch?comparison=previous")
    } else {
        format!("{path}/patch")
    };
    let link = |tab| ReviewQuery::link(&path, tab, query.comparison);
    let failed = revision
        .checks
        .iter()
        .filter(|check| matches!(check.status, Status::Failed | Status::Errored))
        .count();
    Ok(review_layout(
        title,
        html! {
            @let ticket = adoption.map(|source| &source.kaneo).or_else(|| plan.map(|plan| &plan.kaneo));
            (super::review_header(title, (ticket.and_then(|t| t.ticket_key.as_deref()).unwrap_or(&revision.ticket_id), ticket.and_then(|t| t.url.as_deref())), &crate::git::repository(&revision.repo), plan, format!("Code r{}", entry.number), (label, variant)))
            @if let Some(source) = adoption {
                div.related-review {
                    span.badge data-variant="outline" { "Adopted from GitHub" }
                    a.btn data-variant="outline" data-size="sm" href=(&source.pr_url) { "Open original PR →" }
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
                aside.revision-notice {
                    span { "This revision is read-only" }
                    @if !latest { @if let Some(current) = revision.history.first() {
                        a href=(format!("/revisions/{}", current.id)) { "Open latest revision →" }
                    } }
                }
            }
            div.review-grid {
                div.review-content {
                    nav.review-tabs aria-label="Revision content" {

                        @let checks_label = if query.tab != Tab::Overview && failed > 0 { format!("Overview · {failed} failed") } else { "Overview".into() };
                        (review_tab(&checks_label, &link(&Tab::Overview), query.tab == Tab::Overview, None))
                        (review_tab("Revisions", &link(&Tab::Revisions), query.tab == Tab::Revisions, Some(revision.history.len())))
                        (review_tab("Changes", &link(&Tab::Changes), query.tab == Tab::Changes, None))
                    }
                    @if query.tab == Tab::Changes {
                        @let target = revision.target_branch.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/");
                        div.changes-toolbar {
                            @if let Some(patch) = &patch { (patch.summary()) }
                            @if previous.is_some() {
                                form.compare-range method="get" action=(&path) {
                                    input type="hidden" name="tab" value="changes";
                                    select.select aria-label="Comparison range" name="comparison" {
                                        option value="previous" selected[incremental] { "Since last revision" }
                                        option value="all" selected[!incremental] { "All changes against " (target) }
                                    }
                                    noscript { button.btn type="submit" { "Apply" } }
                                }
                            } @else { span.review-meta { "Against " (target) } }
                            @if patch.is_some() { a.patch-download href=(download) { "Download patch" } }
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

                    } @else if let Some(history) = history {
                        nav.revision-index aria-label="Revision history" {
                            (history)
                        }
                    } @else {
                        @let changes = ReviewQuery::link(&path, &Tab::Changes, if previous.is_some() { Comparison::All } else { Comparison::Previous });
                        (check_results(&revision.checks, &link(&Tab::Overview), patch.as_ref().map(|patch| (changes.as_str(), patch))))
                        (verification(revision))
                        (discussion(revision, comments))
                    }
                }
                div.review-aside.review-sidebar {
                    @if let Some(by) = &revision.reviewed_by {
                        section.card {
                            header {
                                h2 { "Review decision" }
                                p { (label) " by " (by) @if let Some(at) = &revision.decided_at { " · " (super::timestamp(at)) } }
                            }
                            @if revision.feedback.is_some() && query.tab != Tab::Overview {
                                div { a href=(format!("{path}#reviewer-feedback")) { "View feedback →" } }
                            }
                        }
                    }
                    @if revision.can_decide(id) {
                        details.review-details open {
                            summary id="decision" { "Record a decision" }
                            div {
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
                    details.review-details.revision-details {
                        summary { @if adoption.is_some() { "Pull request details" } @else { "Agent details" } }
                        div {
                            @if let Some(source) = adoption { (adoption_summary(source, revision, entry, label)) }
                            @else {
                                (run_facts(RunTrace { requester: revision.run.requester.as_ref(), agent: revision.run.agent.as_ref(), mcp_client: revision.run.mcp_client.as_ref(), submitted_by: None, reviewed_by: revision.reviewed_by.as_deref(), submitted_at: &revision.submitted_at }))
                            }
                            @if revision.run.agent.is_none() || adoption.is_some() {
                                dl.run-facts { div { dt { "Submitted" } dd { (super::timestamp(&revision.submitted_at)) } } }
                            }
                        }
                    }
                    details.review-details.revision-details {
                        summary { "Git details" }
                        div { (snapshot_bar(revision)) }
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
                p { "Reconstructed from the PR and ticket for commit " (super::commit_chip(&revision.head_sha)) ". No Factory plan was created." }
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

    }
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
