use axum::extract::Query;

use super::{
    Extension, Form, Html, MISSING_REVIEWER, Path, Redirect, ReviewForm, RunTrace, State, WebError,
    html, review_layout, review_tab, reviewer_identity, run_facts,
};
use crate::{
    checks::{Check, Kind, Status},
    revisions::{self, Revision},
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
    let (tab, meta) = (query.tab == Tab::Changes, query.meta == MetaTab::Snapshot);
    let (revision, diff, can_approve) = db
        .run(move |conn| {
            let tx = conn.transaction()?;
            let revision = revisions::get(&tx, id)?;
            tx.commit()?;
            let can_approve = revision.has_changes() == Ok(true);
            let needs_preview = tab
                || meta
                || revision
                    .checks
                    .iter()
                    .any(|check| check.findings.iter().any(|finding| finding.path.is_some()));
            let diff = needs_preview.then(|| revision.preview());
            Ok((revision, diff, can_approve))
        })
        .await?;
    render(id, &revision, diff, can_approve, reviewer.is_some(), query)
}

pub(super) async fn download_patch(
    State(db): State<Store>,
    Path(id): Path<i64>,
) -> Result<axum::response::Response, WebError> {
    use axum::{body::Body, http::header, response::IntoResponse};
    let file = db
        .run(move |conn| {
            let revision = revisions::get(conn, id)?;
            crate::git::review_patch(
                &revision.plan.workspace.root,
                &revision.base_sha,
                &revision.head_sha,
            )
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

pub(super) fn check_results(
    checks: &[Check],
    refresh: &str,
    patch: Option<(&str, &super::diff::Patch<'_>)>,
) -> maud::Markup {
    let pending = checks.iter().filter(|check| check.status.pending()).count();
    let total = |status| checks.iter().filter(|check| check.status == status).count();
    let (agents, submitted): (Vec<_>, Vec<_>) =
        checks.iter().partition(|check| check.kind == Kind::Agent);
    const ROUTINE_CHECK_LIMIT: usize = 5;
    let mut routine_count = 0;
    let (visible, overflow): (Vec<_>, Vec<_>) = submitted.into_iter().partition(|check| {
        if matches!(check.status, Status::Passed | Status::Skipped) {
            routine_count += 1;
            routine_count <= ROUTINE_CHECK_LIMIT
        } else {
            true
        }
    });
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
            div.check-groups {
                @if checks.is_empty() {
                    p.check-empty.review-meta { "No checks for this review." }
                }
                @if !agents.is_empty() {
                    section.check-group aria-labelledby="agent-checks" {
                        h3 id="agent-checks" { "Agent checks" }
                        ul.check-rows {
                            @for check in agents { (agent_check(check, patch)) }
                        }
                    }
                }
                @if !visible.is_empty() {
                    section.check-group aria-labelledby="submitted-checks" {
                        h3 id="submitted-checks" { "Submitted checks" }
                        (submitted_checks(&visible))
                        @if !overflow.is_empty() {
                            details.check-overflow {
                                summary { "Show " (overflow.len()) " more submitted " (if overflow.len() == 1 { "check" } else { "checks" }) }
                                (submitted_checks(&overflow))
                            }
                        }
                    }
                }
            }
        }
    }
}

fn submitted_checks(checks: &[&Check]) -> maud::Markup {
    html! {
        ul.check-rows {
            @for check in checks {
                @let (tone, label) = check_badge(check.status);
                @let icon = match check.status { Status::Passed => "✓", Status::Failed => "×", _ => "−" };
                li.check-row {
                    span.check-icon data-check-state=(tone) aria-hidden="true" { (icon) }
                    div.check-description {
                        strong { (check.name) }
                        @if let Some(details) = &check.details { p.review-meta { (details) } }
                    }
                    (check_tag(tone, label))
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
                                    div.finding-evidence { (crate::markdown::render_finding(&finding.evidence)) }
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
    diff: Option<Result<String, &str>>,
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
    let plan = &revision.plan;
    let plan_superseded = plan.version != plan.current_version;
    let (label, variant) = status(&entry.state, latest && !plan_superseded);
    let title = plan
        .kaneo
        .title
        .as_deref()
        .or(plan.kaneo.ticket_key.as_deref())
        .unwrap_or(&plan.ticket_id);
    let path = format!("/revisions/{id}");
    let patch = diff
        .as_ref()
        .and_then(|diff| diff.as_ref().ok())
        .filter(|text| !text.is_empty())
        .map(|text| super::diff::Patch::parse(text));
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
            @if plan_superseded {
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
                        (review_tab("Checks", &ReviewQuery::link(&path, &Tab::Checks, &query.meta), query.tab == Tab::Checks, Some(revision.checks.len())))
                        (review_tab("Changes", &ReviewQuery::link(&path, &Tab::Changes, &query.meta), query.tab == Tab::Changes, None))
                    }
                    @if query.tab == Tab::Changes {
                        @if can_approve {
                            a.btn data-variant="outline" data-size="sm" href=(format!("{path}/patch")) { "Download patch" }
                        }
                        @if let Some(patch) = &patch {
                            div.diff-body { (patch.render()) }
                        } @else if let Some(Err(message)) = diff {
                            p.review-meta role="status" { (message) }
                        } @else {
                            p.review-meta { "No changes between the recorded base and head." }
                        }
                    } @else {
                        @let changes = ReviewQuery::link(&path, &Tab::Changes, &query.meta);
                        (check_results(&revision.checks, &ReviewQuery::link(&path, &Tab::Checks, &query.meta), patch.as_ref().map(|patch| (changes.as_str(), patch))))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_checks_precede_submitted_checks_and_only_routine_checks_overflow() {
        let check = |name: &str, kind, status| Check {
            name: name.into(),
            kind,
            status,
            details: None,
            model: None,
            findings: Vec::new(),
            error: None,
        };
        let mut checks: Vec<_> = (1..=6)
            .map(|n| check(&format!("routine-{n}"), Kind::Submitted, Status::Passed))
            .collect();
        checks.extend([
            check("skipped-check", Kind::Submitted, Status::Skipped),
            check("failed-check", Kind::Submitted, Status::Failed),
            check("agent-review", Kind::Agent, Status::Running),
        ]);

        let body = check_results(&checks, "/revisions/1", None).into_string();
        let (visible, overflow) = body
            .split_once("<details class=\"check-overflow\">")
            .unwrap();
        assert!(visible.find("agent-review").unwrap() < visible.find("Submitted checks").unwrap());
        assert!(visible.contains("Agent checks"));
        assert!(visible.contains("6 passed"));
        assert!(visible.contains("1 skipped"));
        assert!(visible.contains("Refresh status"));
        for n in 1..=5 {
            assert!(visible.contains(&format!("routine-{n}")));
        }
        assert!(visible.contains("failed-check"));
        assert!(!visible.contains("routine-6"));
        assert!(!visible.contains("skipped-check"));
        assert!(overflow.contains("Show 2 more submitted checks"));
        assert!(overflow.contains("routine-6"));
        assert!(overflow.contains("skipped-check"));
        assert!(!overflow.contains("failed-check"));

        let short = check_results(&checks[..5], "/revisions/1", None).into_string();
        assert!(!short.contains("Agent checks"));
        assert!(!short.contains("check-overflow"));
    }
}
