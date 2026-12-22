mod adopt;
pub(crate) mod changes;
mod command_room;
pub(crate) use command_room::slack;
pub(crate) mod components;
mod diff;
mod finding_explanation;
mod live_checks;
pub(crate) mod oidc;
mod review_attachments;
mod review_files;
mod traceability;

use axum::{
    Form, Router,
    extract::{Extension, Path, Query, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use components::{ButtonStyle, badge, button_link, card, review_notice, submit_button};
use maud::{DOCTYPE, Markup, PreEscaped, html};
use serde::Deserialize;

use crate::{
    attachments, markdown,
    store::{self, Decision, Error, REVIEW_STATES, Store, Version},
};

#[cfg(test)]
pub fn router(store: Store, allowed_hosts: Vec<String>, reviewer: Option<String>) -> Router {
    browser_router(store, allowed_hosts, reviewer, None)
}

pub(crate) fn browser_router(
    store: Store,
    allowed_hosts: Vec<String>,
    reviewer: Option<String>,
    oidc: Option<oidc::Auth>,
) -> Router {
    let router = Router::new()
        .route("/", get(command_room::page))
        .route("/command-room/list", get(crate::directory::list_fragment))
        .route(
            "/command-room/review/{kind}/{id}",
            get(command_room::review::preview).post(command_room::review::decide),
        )
        .route("/workflows", get(command_room::workflow_page))
        .route("/command-room", get(command_room::page))
        .route("/command-room/events", get(command_room::events))
        .route(
            "/command-room/chat",
            get(command_room::chat::events).post(command_room::chat::send),
        )
        .route(
            "/assets/command-room.js",
            get(async || js(include_str!("assets/command-room.js"))),
        )
        .route("/adopt", get(adopt::form).post(adopt::submit))
        .route(
            "/assets/mermaid.js",
            get(async || js(include_str!("assets/mermaid.min.js"))),
        )
        .route(
            "/assets/diagrams.js",
            get(async || js(include_str!("assets/diagrams.js"))),
        )
        .route(
            "/assets/highlight.js",
            get(async || js(include_str!("assets/highlight.min.js"))),
        )
        .route(
            "/assets/review-files-worker.js",
            get(async || js(include_str!("assets/review-files-worker.js"))),
        )
        .route(
            "/assets/review-files.js",
            get(async || js(include_str!("assets/review-files.js"))),
        )
        .route(
            "/assets/history.js",
            get(async || js(include_str!("assets/history.js"))),
        )
        .route(
            "/assets/basecoat.css",
            get(async || css(include_str!("assets/basecoat-vega.min.css"))),
        )
        .route(
            "/assets/review.css",
            get(async || css(include_str!("assets/review.css"))),
        )
        .route(
            "/assets/live-checks.js",
            get(async || js(include_str!("assets/live-checks.js"))),
        )
        .route("/reviews/{version}/check-events", get(live_checks::plan))
        .route(
            "/revisions/{revision}/check-events",
            get(live_checks::revision),
        )
        .route(
            "/assets/finding-explanation.js",
            get(async || js(include_str!("assets/finding-explanation.js"))),
        )
        .route(
            "/reviews/{version}/explain-finding",
            post(finding_explanation::plan),
        )
        .route(
            "/revisions/{revision}/explain-finding",
            post(finding_explanation::revision),
        )
        .route("/reviews/{version}", get(review))
        .route(
            "/reviews/{version}/attachments/{position}",
            get(review_attachments::image),
        )
        .route("/reviews/{version}/approve", post(approve))
        .route(
            "/reviews/{version}/findings/{issue}/dismiss",
            post(changes::dismiss_finding),
        )
        .route("/reviews/{version}/changes", post(request_changes))
        .route("/reviews/{version}/cancel", post(cancel))
        .route(
            "/tickets/{ticket}/traceability.png",
            get(traceability::ticket),
        )
        .route(
            "/revisions/{revision}/traceability.png",
            get(traceability::revision),
        )
        .route(
            "/revisions/{revision}/traceability-download",
            get(traceability::download),
        )
        .route("/revisions/{revision}", get(changes::review))
        .route(
            "/revisions/{revision}/attachments/{position}",
            get(review_attachments::revision_image),
        )
        .route("/revisions/{revision}/files", get(review_files::browse))
        .route("/revisions/{revision}/patch", get(changes::download_patch))
        .route("/revisions/{revision}/approve", post(changes::approve))
        .route(
            "/revisions/{revision}/findings/{issue}/dismiss",
            post(changes::dismiss_finding),
        )
        .route(
            "/revisions/{revision}/changes",
            post(changes::request_changes),
        );
    let router = if let Some(auth) = &oidc {
        router
            .layer(middleware::from_fn_with_state(
                auth.clone(),
                oidc::require_session,
            ))
            .route(oidc::CALLBACK, get(oidc::callback).with_state(auth.clone()))
    } else {
        router
    };
    router
        .layer(middleware::from_fn_with_state(
            (allowed_hosts, oidc.map(|auth| auth.origin().to_owned())),
            review_browser,
        ))
        .layer(Extension(finding_explanation::Slot::default()))
        .layer(Extension(reviewer))
        .with_state(store)
}

async fn review_browser(
    State((allowed_hosts, origin)): State<(Vec<String>, Option<String>)>,
    request: Request,
    next: Next,
) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let Some(host) = host.filter(|host| allowed_hosts.iter().any(|allowed| allowed == host)) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let auth_callback = origin.is_some() && request.uri().path() == oidc::CALLBACK;
    let origin_expected = origin.unwrap_or_else(|| format!("http://{host}"));
    if request.method() == Method::POST
        && !request
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|origin| origin == origin_expected.as_str())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; connect-src 'self'; style-src 'self'; img-src data:; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
    ));
    if auth_callback {
        response.headers_mut().insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn css(content: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], content)
}

fn js(content: &'static str) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        content,
    )
}

fn commit_chip(sha: &str) -> Markup {
    html! {
        span.commit-id title=(format!("Commit {sha}")) {
            svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" aria-hidden="true" { circle cx="8" cy="8" r="3" {} path d="M1 8h4m6 0h4" {} }
            span.visually-hidden { "Commit " } code { (sha.get(..8).unwrap_or(sha)) }
        }
    }
}

fn timestamp(utc: &str) -> Markup {
    timestamp_at(utc, jiff::Timestamp::now())
}

fn timestamp_at(utc: &str, now: jiff::Timestamp) -> Markup {
    let datetime = format!("{}Z", utc.replace(' ', "T"));
    let Ok(instant) = datetime.parse::<jiff::Timestamp>() else {
        return html! { (utc) };
    };
    let seconds = instant.as_second() - now.as_second();
    let elapsed = seconds.abs();
    let (size, unit) = match elapsed {
        31_536_000.. => (31_536_000, "year"),
        2_592_000.. => (2_592_000, "month"),
        86_400.. => (86_400, "day"),
        3600.. => (3600, "hour"),
        60.. => (60, "minute"),
        _ => (1, "second"),
    };
    let n = elapsed / size;
    let title = instant
        .in_tz("Europe/Amsterdam")
        .map(|local| {
            local
                .strftime("%d %b %Y, %H:%M:%S %Z (Europe/Amsterdam)")
                .to_string()
        })
        .unwrap_or_else(|_| format!("{utc} UTC"));
    html! {
        time datetime=(datetime) title=(title) {
            @if seconds == 0 { "just now" } @else {
                @if seconds > 0 { "in " } (n) " " (unit) @if n != 1 { "s" } @if seconds < 0 { " ago" }
            }
        }
    }
}

#[test]
fn renders_amsterdam_time_without_javascript() {
    for (utc, now, clock, label) in [
        (
            "2026-03-29 00:59:00",
            "2026-03-29T01:01:00Z",
            "01:59:00 CET",
            "2 minutes ago",
        ),
        (
            "2026-03-29 01:00:00",
            "2026-03-29T00:00:00Z",
            "03:00:00 CEST",
            "in 1 hour",
        ),
    ] {
        let markup = timestamp_at(utc, now.parse().unwrap()).into_string();
        assert!(markup.contains(clock) && markup.contains(label), "{markup}");
    }
}

pub fn layout(title: &str, content: Markup, diagrams: bool) -> Html<String> {
    review_layout(title, content, diagrams, "Plan review")
}

pub(crate) fn review_layout(
    title: &str,
    content: Markup,
    diagrams: bool,
    label: &str,
) -> Html<String> {
    Html(
        html! {
            (DOCTYPE)
            html lang="en" {
                head {
                    meta charset="utf-8";
                    meta name="viewport" content="width=device-width, initial-scale=1";
                    title { (title) " · Software Factory" }
                    link rel="stylesheet" href="/assets/basecoat.css";
                    link rel="stylesheet" href="/assets/review.css";
                    script src="/assets/history.js" defer {}
                    @if diagrams {
                        script src="/assets/mermaid.js" defer {}
                        script src="/assets/diagrams.js" defer {}
                    }
                }
                body {
                    header.site-header {
                        nav.shell.site-nav aria-label="Main" {
                            a.wordmark href="/" {
                                span.wordmark-icon aria-hidden="true" { "SF" }
                                "Software Factory"
                            }
                            (badge(label, "outline", None))
                            (button_link(html! {
                                svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
                                    title { "Command Room" }
                                    rect x="1.5" y="2.5" width="13" height="11" rx="2" {}
                                    path d="M3.5 8h2.25L7 5.75l2 4.5L10.25 8h2.25" {}
                                }
                                span.visually-hidden { "Command Room" }
                            }, "/", Some("site-command-room")))
                        }
                    }
                    main.shell { (content) }
                }
            }
        }
        .into_string(),
    )
}

fn review_header(
    title: &str,
    ticket: (&str, Option<&str>),
    repository: Markup,
    parent_plan: Option<&Version>,
    artifact: String,
    status: (&str, &str, &str),
    related: Markup,
) -> Markup {
    html! {
        header.review-header {
            nav.review-crumbs aria-label="Breadcrumb" {
                a href="/" { "Reviews" }
                span aria-hidden="true" { "/" }
                @if let Some(url) = ticket.1.filter(|url| store::http_url(url)) { a href=(url) { (ticket.0) } } @else { span { (ticket.0) } }
                span aria-hidden="true" { "/" }
                @if let Some(plan) = parent_plan {
                    a href=(format!("/reviews/{}", plan.version)) { "Plan v" (plan.number) }
                    span aria-hidden="true" { "/" }
                }
                span aria-current="page" { (artifact) }
            }
            h1 { (title) }
            div.review-context { (repository) (badge(status.1, status.2, Some(status.0))) (related) }
        }
    }
}

pub fn repository_link(repo: &crate::git::Repository) -> Markup {
    let short_name = repo
        .name
        .rsplit_once('/')
        .map_or(repo.name.as_str(), |(_, name)| name);
    let icon = html! {
        @if repo.github_checkout {
            span.repository-icon aria-hidden="true" { (PreEscaped(include_str!("assets/github.svg"))) }
        }
    };
    html! {
        @if let Some(url) = &repo.github_url {
            a.repository-link href=(url) {
                (icon) (short_name) span.visually-hidden { " on GitHub" }
            }
        } @else if repo.github_checkout {
            span.repository-label title="GitHub checkout path; no remote configured" {
                (icon) (short_name)
            }
        } @else {
            span { (repo.name) }
        }
    }
}

pub(crate) fn review_tab(label: &str, href: &str, selected: bool, count: Option<usize>) -> Markup {
    html! {
        a href=(href) aria-current=[selected.then_some("page")] {
            (label)
            @if let Some(count) = count {
                (badge(count, "outline", None))
            }
        }
    }
}

fn review_body(
    tabs: [(&str, bool); 3],
    history_count: usize,
    extra_tabs: Markup,
    before_tabs: Markup,
    content: Markup,
    sidebar: Markup,
) -> Markup {
    html! {
        div.review-grid {
            div.review-content {
                (before_tabs)
                nav.review-tabs.review-page-tabs aria-label="Review content" {
                    @for ((label, count), (href, selected)) in [("Overview", None), ("History", Some(history_count)), ("Changes", None)].into_iter().zip(tabs) {
                        (review_tab(label, href, selected, count))
                    }
                    (extra_tabs)
                }
                (content)
            }
            div.review-aside.review-sidebar { (sidebar) }
        }
    }
}

fn plan_title(version: &Version) -> &str {
    version
        .kaneo
        .title
        .as_deref()
        .or_else(|| version.plan.lines().next()?.trim().strip_prefix("# "))
        .or(version.kaneo.ticket_key.as_deref())
        .unwrap_or(&version.ticket_id)
}

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum PlanTab {
    #[default]
    #[serde(alias = "plan", alias = "checks")]
    Overview,
    Versions,
    Changes,
}

#[derive(Deserialize)]
struct PlanQuery {
    #[serde(default)]
    tab: PlanTab,
}

async fn review(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
    Query(query): Query<PlanQuery>,
) -> Result<Response, WebError> {
    let (version, history, revisions, documents, comments, plan_diff) = db
        .run(move |conn| {
            let tx = conn.transaction()?;
            let version = store::get(&tx, id)?;
            let history = store::history(&tx, &version.ticket_id)?;
            let revisions = crate::revisions::histories(&tx, Some(&version.ticket_id))?
                .remove(&version.ticket_id)
                .unwrap_or_default();
            let documents = if query.tab == PlanTab::Overview {
                review_attachments::Documents::plan(&tx, id)?
            } else {
                review_attachments::Documents::default()
            };
            let comments = if query.tab == PlanTab::Overview {
                crate::comments::list(&tx, store::RunOwner::Plan(id))?
            } else {
                Vec::new()
            };
            let comparison = if query.tab == PlanTab::Changes {
                if let Some((previous, text)) = store::previous_plan(&tx, id)? {
                    Some((
                        text,
                        attachments::list(&tx, store::RunOwner::Plan(previous))?,
                        attachments::list(&tx, store::RunOwner::Plan(id))?,
                    ))
                } else {
                    None
                }
            } else {
                None
            };
            tx.commit()?;
            let plan_diff = comparison.map(|(previous, before, after)| PlanDiff {
                text: crate::git::plan_diff(&previous, &version.plan),
                attachments: review_attachments::changes(&before, &after),
            });
            Ok((version, history, revisions, documents, comments, plan_diff))
        })
        .await?;
    Ok(render_review(
        &version,
        &history,
        &revisions,
        query.tab,
        &documents,
        &comments,
        plan_diff,
        reviewer.is_some(),
    ))
}

struct PlanDiff {
    text: std::io::Result<String>,
    attachments: Markup,
}

fn render_review(
    version: &Version,
    history: &[store::VersionEntry],
    revisions: &[crate::revisions::Entry],
    tab: PlanTab,
    documents: &review_attachments::Documents,
    comments: &[crate::comments::Comment],
    plan_diff: Option<PlanDiff>,
    has_reviewer: bool,
) -> Response {
    let current = version.version == version.current_version;
    let approval_required = version.workflow.has(crate::workflow::Stage::ApprovePlan);
    let pending = current && version.decision == Decision::Pending && approval_required;
    let cancellable = current && !matches!(version.decision, Decision::Cancelled { .. });
    let review = version
        .previous_decision
        .as_ref()
        .unwrap_or(&version.decision);
    let status = match version.decision {
        Decision::Pending if !current => ("superseded", "Superseded", "outline"),
        Decision::Pending if !approval_required => {
            ("pending", "Plan approval not required", "outline")
        }
        Decision::Pending => REVIEW_STATES[0],
        Decision::Approved { .. } => REVIEW_STATES[1],
        Decision::ChangesRequested { .. } => REVIEW_STATES[2],
        Decision::Cancelled { .. } => REVIEW_STATES[3],
    };
    let key = version
        .kaneo
        .ticket_key
        .as_deref()
        .unwrap_or(&version.ticket_id);
    let title = plan_title(version);
    let repo = crate::git::repository(&version.workspace.repo);
    let git_commit = version.workspace.commit.as_deref();
    let path = format!("/reviews/{}", version.version);
    let versions_path = format!("{path}?tab=versions");
    let changes_path = format!("{path}?tab=changes");
    let (content, diagrams) = match tab {
        PlanTab::Overview => {
            let (plan, diagrams) = markdown::render(&version.plan);
            let (attachments, attachment_diagrams) =
                review_attachments::overview(&path, &version.attachments, documents);
            (
                html! {
                    @if !version.checks.is_empty() { (live_checks::view(&path, &version.checks, changes::check_results(&version, &path))) }
                    article.plan-document aria-label="Implementation plan" {
                        div.plan-markdown { (plan) }
                    }
                    (attachments)
                    @let feedback = review.feedback().map(|body| (version.reviewed_by.as_deref().unwrap_or("Reviewer"), version.decided_at.as_deref(), body));
                    (changes::discussion(comments, feedback))
                },
                diagrams || attachment_diagrams,
            )
        }
        PlanTab::Changes => (
            html! {
                @match plan_diff.as_ref().map(|diff| &diff.text) {
                    None => { p.review-meta { "This is the first version. There is no previous plan to compare." } }
                    Some(Err(_)) => { p.review-meta role="status" { "Could not compare the plan versions." } }
                    Some(Ok(patch)) if patch.is_empty() => { p.review-meta { "No changes to the plan text." } }
                    Some(Ok(patch)) => { div.diff-body { (diff::Patch::parse(patch).render_plan()) } }
                }
                @if let Some(diff) = plan_diff { (diff.attachments) }
            },
            false,
        ),
        PlanTab::Versions => (version_history(version, history), false),
    };
    let repository = html! {
        (repository_link(&repo))
        (components::pull_request_link(revisions.iter()
            .filter(|revision| revision.plan_version_id == Some(version.version))
            .find_map(|revision| revision.published_pr_url.as_deref())))
    };
    let page = layout(
        title,
        html! {
            (review_header(title, (key, version.kaneo.url.as_deref()), repository, None, format!("Plan v{}", version.number), status, html! {
                @if let Some(revision) = revisions.iter().find(|r| r.plan_version_id == Some(version.version)) {
                    (button_link(html! { "Review code" span aria-hidden="true" { "→" } }, &format!("/revisions/{}", revision.id), Some("related-review-link")))
                }
            }))
            @if !current {
                (review_notice("This version is read-only", None, Some((&format!("/reviews/{}", version.current_version), "Open current version"))))
            }
            (review_body(
                [(&path, tab == PlanTab::Overview), (&versions_path, tab == PlanTab::Versions), (&changes_path, tab == PlanTab::Changes)],
                history.len(), html! {}, html! {}, content, html! {
                        (components::follow_ups(&version.follow_ups))
                        @if let Decision::Cancelled { by, at, reason } = &version.decision {
                            (card(None, Some("cancelled"), html! {
                                h2 id="cancelled" { "Plan cancelled" }
                                p { "Cancelled by " (by) " · " (timestamp(at)) }
                            }, html! {
                                @if reason.is_some() || !matches!(review, Decision::Pending) {
                                    div {
                                        @if let Some(reason) = reason { p.plan-text { (reason) } }
                                        @if matches!(review, Decision::Approved { .. }) { p.review-meta { "Previously approved" } }
                                        @if matches!(review, Decision::ChangesRequested { .. }) { p.review-meta { "Changes were previously requested" } }
                                    }
                                }
                            }))
                        }
                        @let outcome = match review {
                            Decision::Approved { .. } => Some("Approved"),
                            Decision::ChangesRequested { .. } => Some("Changes requested"),
                            _ => None,
                        };
                        @if let Some(label) = outcome {
                            @let feedback_url = (tab != PlanTab::Overview && review.feedback().is_some()).then(|| format!("{path}#reviewer-feedback"));
                            (review_decision(label, version.reviewed_by.as_deref(), version.decided_at.as_deref(), feedback_url.as_deref()))
                        }
                        @if cancellable { (decision_card(&path, version.number, pending, git_commit.is_some(), has_reviewer)) }
                        details.review-details.revision-details {
                            summary { "Agent details" }
                            div { (run_trace(version))
                                @if version.agent.is_none() { dl.run-facts { div { dt { "Submitted" } dd { (timestamp(&version.submitted_at)) } } } }
                            }
                        }
                        details.review-details.revision-details {
                            summary { "Git details" }
                            div { dl.run-facts {
                                @if let Some(board) = version.kaneo.board_name.as_ref().or(version.kaneo.board_id.as_ref()) { div { dt { "Board" } dd { (board) } } }
                                @if let Some(branch) = &version.workspace.branch { div { dt { "Branch" } dd { code { (branch) } } } }
                                div { dt { "Commit" } dd { @if let Some(commit) = git_commit { (commit_chip(commit)) } @else { "Not recorded" } } }
                            } }
                        }
            }))
        },
        diagrams,
    );
    let images = tab == PlanTab::Overview
        && version.attachments.iter().any(|attachment| {
            attachment
                .media_type
                .as_deref()
                .is_some_and(|mime| mime.starts_with("image/"))
        });
    document_response(page, diagrams, images)
}

fn document_response(page: Html<String>, diagrams: bool, images: bool) -> Response {
    let mut response = page.into_response();
    if diagrams || images {
        let styles = if diagrams {
            "'self' 'unsafe-inline'"
        } else {
            "'self'"
        };
        let images = if images { "'self' data:" } else { "data:" };
        if let Ok(policy) = HeaderValue::from_str(&format!(
            "default-src 'none'; script-src 'self'; connect-src 'self'; style-src {styles}; img-src {images}; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
        )) {
            response
                .headers_mut()
                .insert(header::CONTENT_SECURITY_POLICY, policy);
        }
    }
    response
}

struct RunTrace<'a> {
    requester: Option<&'a store::GitIdentity>,
    agent: Option<&'a store::Agent>,
    mcp_client: Option<&'a store::ClientIdentity>,
    submitted_by: Option<&'a str>,
    reviewed_by: Option<&'a str>,
    submitted_at: &'a str,
}

fn run_trace(version: &Version) -> Markup {
    html! {
        @if version.agent.is_some() || version.requester.is_some() || version.submitted_by.is_some() || version.reviewed_by.is_some() {
            section aria-label="Run provenance" {
                (run_facts(RunTrace {
                    requester: version.requester.as_ref(), agent: version.agent.as_ref(),
                    mcp_client: version.mcp_client.as_ref(), submitted_by: version.submitted_by.as_deref(),
                    reviewed_by: version.reviewed_by.as_deref(), submitted_at: &version.submitted_at,
                }))
            }
        }
    }
}

fn run_facts(trace: RunTrace<'_>) -> Markup {
    let legacy_bridge = trace.mcp_client.is_none()
        && trace
            .agent
            .is_some_and(|agent| crate::harness::is_plan_review_bridge(&agent.name));
    html! {
        dl.run-facts {
            @if let Some(agent) = trace.agent {
                @let harness = crate::harness::Harness::from_client(&agent.name);
                @if !legacy_bridge {
                    div.run-harness {
                        dt { "Harness" }
                        dd {
                            (harness.icon())
                            span { strong { (harness.name) } span.run-version { (agent.version) } }
                        }
                    }
                }
                @if let Some(model) = &agent.model {
                    div {
                        dt { "Model" }
                        dd { code { (model) } }
                    }
                }
            }
            @if let Some(requester) = trace.requester {
                div {
                    dt { "Requester" }
                    dd { strong { (requester.name) } span.review-meta.run-email { (requester.email) } }
                }
            } @else if let Some(submitter) = trace.submitted_by {
                div { dt { "Submitted by" } dd { (submitter) } }
            }
            @if let Some(reviewer) = trace.reviewed_by {
                div { dt { "Reviewer" } dd { (reviewer) } }
            }
        }
        @if let Some(agent) = trace.agent {
            dl.run-context {
                div { dt { "Submitted" } dd { (timestamp(trace.submitted_at)) } }
                @if let Some(reasoning) = &agent.reasoning { div { dt { "Reasoning" } dd { (reasoning) } } }
                @if let Some(session) = &agent.session_id { div { dt { "Session" } dd { code { (session) } } } }
                @if let Some(peer) = trace.mcp_client {
                    @if crate::harness::Harness::from_client(&peer.name).name != crate::harness::Harness::from_client(&agent.name).name || peer.version != agent.version {
                        div { dt { "MCP client" } dd { (peer.name) " " (peer.version) } }
                    }
                } @else if legacy_bridge {
                    div { dt { "MCP client" } dd { (agent.name) " " (agent.version) } }
                }
            }
        }
    }
}

const MISSING_REVIEWER: &str =
    "Configure a valid Git user.name for the web server and restart it to record review decisions.";

fn reviewer_identity(reviewer: Option<String>) -> Result<String, Error> {
    reviewer.ok_or(Error::Invalid(MISSING_REVIEWER))
}

fn review_decision(
    label: &str,
    by: Option<&str>,
    at: Option<&str>,
    feedback_url: Option<&str>,
) -> Markup {
    card(
        None,
        None,
        html! {
            h2 { "Review decision" }
            p { (label) @if let Some(by) = by { " by " (by) } @if let Some(at) = at { " · " (timestamp(at)) } }
        },
        html! { @if let Some(href) = feedback_url { div { a href=(href) { "View feedback →" } } } },
    )
}

fn decision_panel(label: &str, notices: Markup, form: Markup) -> Markup {
    html! {
        details.review-details open {
            summary id="decision" { (label) }
            (notices)
            div { (form) }
        }
    }
}

fn decision_feedback(placeholder: &str, has_reviewer: bool, approve: Markup) -> Markup {
    html! {
        div.field {
            label.label for="feedback" { "Feedback" }
            textarea.textarea id="feedback" name="feedback" rows="4" maxlength="4096" placeholder=(placeholder) {}
        }
        div.review-buttons {
            (submit_button("Request changes", ButtonStyle::Primary, None, !has_reviewer))
            (approve)
        }
    }
}

fn decision_card(
    path: &str,
    number: i64,
    pending: bool,
    git_bound: bool,
    has_reviewer: bool,
) -> Markup {
    decision_panel(
        if pending {
            "Record a decision"
        } else {
            "Plan actions"
        },
        html! {
            @if pending { div {
                @if !has_reviewer { p { (MISSING_REVIEWER) } }
                @if !git_bound { p { "Submit a Git-based revision to enable approval." } }
            } }
        },
        html! {
            form.decision-actions method="post" action=(format!("{path}/changes")) {
                @if pending {
                    (decision_feedback("Optional for approval; required to request changes", has_reviewer, submit_button(format_args!("Approve version {number}"), ButtonStyle::Outline, Some(&format!("{path}/approve")), !git_bound || !has_reviewer)))
                }
                details.cancel-panel {
                    summary.btn role="button" data-variant="outline" data-size="sm" { "Cancel plan" }
                    div.cancel-confirmation {
                        p.review-meta { "Cancellation is final. It revokes approval but won’t undo work already started." }
                        div.field {
                            label.label for="cancel-reason" { "Reason (optional)" }
                            textarea.textarea id="cancel-reason" name="reason" rows="3" maxlength="1024" {}
                        }
                        (submit_button("Confirm cancellation", ButtonStyle::Destructive, Some(&format!("{path}/cancel")), !has_reviewer))
                    }
                }
            }
        },
    )
}

fn version_history(version: &Version, history: &[store::VersionEntry]) -> Markup {
    html! {
        nav.revision-index aria-label="Version history" {
                ol.commit-history data-history="Version history" data-page-size="10" {
                    @for entry in history {
                        @let latest = entry.id == version.current_version;
                        @let (state, label, variant) = if entry.state == "pending" && !latest {
                            ("superseded", "Superseded", "outline")
                        } else {
                            REVIEW_STATES.iter().find(|(state, _, _)| *state == entry.state).copied().unwrap_or(("", "Unknown", "outline"))
                        };
                        li {
                            div {
                                @if entry.id == version.version {
                                    span aria-current="page" { "Version " (entry.number) }
                                } @else {
                                    a href=(format!("/reviews/{}", entry.id)) { "Version " (entry.number) }
                                }
                                p.review-meta { "Submitted " (timestamp(&entry.submitted_at)) @if latest { " · Latest" } }
                            }
                            (badge(label, variant, Some(state)))
                        }
                    }
                }
        }
    }
}

#[derive(Deserialize)]
struct ReviewForm {
    #[serde(default)]
    feedback: String,
}

async fn approve(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
    Form(form): Form<ReviewForm>,
) -> Result<Redirect, WebError> {
    record(
        db,
        id,
        Decision::approve(&form.feedback)?,
        reviewer_identity(reviewer)?,
    )
    .await
}

async fn request_changes(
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

#[derive(Deserialize)]
struct CancellationForm {
    #[serde(default)]
    reason: String,
}

async fn cancel(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
    Form(form): Form<CancellationForm>,
) -> Result<Redirect, WebError> {
    let reviewer = reviewer_identity(reviewer)?;
    db.run(move |conn| store::cancel(conn, id, &reviewer, &form.reason))
        .await?;
    Ok(Redirect::to(&format!("/reviews/{id}")))
}

async fn record(
    db: Store,
    id: i64,
    decision: Decision,
    reviewer: String,
) -> Result<Redirect, WebError> {
    db.run(move |conn| store::decide(conn, id, decision, &reviewer))
        .await?;
    Ok(Redirect::to(&format!("/reviews/{id}")))
}

pub struct WebError(Error);

impl From<Error> for WebError {
    fn from(error: Error) -> Self {
        Self(error)
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let (status, message) = match self.0 {
            Error::NotFound => (StatusCode::NOT_FOUND, self.0.to_string()),
            Error::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, self.0.to_string()),
            Error::Conflict(_) => (StatusCode::CONFLICT, self.0.to_string()),
            Error::Database(_) | Error::Task(_) => {
                eprintln!("{}", self.0);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not read or write the plan store.".to_owned(),
                )
            }
        };
        (
            status,
            layout(
                "Review unavailable",
                card(
                    Some("notice"),
                    None,
                    html! { h1 { "Review unavailable" } p { (message) } },
                    html! {},
                ),
                false,
            ),
        )
            .into_response()
    }
}
