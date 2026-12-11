use axum::{
    Form, Router,
    extract::{Extension, Path, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use maud::{DOCTYPE, Markup, PreEscaped, html};
use serde::Deserialize;

use crate::{
    markdown,
    store::{self, Decision, Error, REVIEW_STATES, Store, Version},
};

pub fn router(store: Store, allowed_hosts: Vec<String>, reviewer: Option<String>) -> Router {
    Router::new()
        .route("/", get(crate::directory::home))
        .route(
            "/assets/mermaid.js",
            get(async || js(include_str!("assets/mermaid.min.js"))),
        )
        .route(
            "/assets/diagrams.js",
            get(async || js(include_str!("assets/diagrams.js"))),
        )
        .route(
            "/assets/basecoat.css",
            get(async || css(include_str!("assets/basecoat-vega.min.css"))),
        )
        .route(
            "/assets/review.css",
            get(async || css(include_str!("assets/review.css"))),
        )
        .route("/reviews/{version}", get(review))
        .route("/reviews/{version}/approve", post(approve))
        .route("/reviews/{version}/changes", post(request_changes))
        .route("/reviews/{version}/cancel", post(cancel))
        .layer(middleware::from_fn_with_state(
            allowed_hosts,
            review_browser,
        ))
        .layer(Extension(reviewer))
        .with_state(store)
}

async fn review_browser(
    State(allowed_hosts): State<Vec<String>>,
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
    if request.method() == Method::POST
        && !request
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|origin| origin == format!("http://{host}").as_str())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(
        "default-src 'none'; style-src 'self'; img-src data:; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
    ));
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

pub fn layout(title: &str, content: Markup, diagrams: bool) -> Html<String> {
    Html(
        html! {
            (DOCTYPE)
            html lang="en" {
                head {
                    meta charset="utf-8";
                    meta name="viewport" content="width=device-width, initial-scale=1";
                    title { (title) " · Plan review" }
                    link rel="stylesheet" href="/assets/basecoat.css";
                    link rel="stylesheet" href="/assets/review.css";
                    @if diagrams {
                        script src="/assets/mermaid.js" defer {}
                        script src="/assets/diagrams.js" defer {}
                    }
                }
                body {
                    header.site-header {
                        nav.shell aria-label="Main" {
                            a.wordmark href="/" {
                                span.wordmark-icon aria-hidden="true" { "✓" }
                                "Plan review"
                            }
                        }
                    }
                    main.shell { (content) }
                }
            }
        }
        .into_string(),
    )
}

pub fn repository_link(repo: &crate::git::Repository) -> Markup {
    let icon = html! {
        @if repo.github_checkout {
            span.repository-icon aria-hidden="true" { (PreEscaped(include_str!("assets/github.svg"))) }
        }
    };
    html! {
        @if let Some(url) = &repo.github_url {
            a.repository-link href=(url) {
                (icon) (repo.name) span.visually-hidden { " on GitHub" }
            }
        } @else if repo.github_checkout {
            span.repository-label title="GitHub checkout path; no remote configured" {
                (icon) (repo.name)
            }
        } @else {
            span { (repo.name) }
        }
    }
}

async fn review(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
) -> Result<Response, WebError> {
    let (version, history) = db
        .run(move |conn| {
            let tx = conn.transaction()?;
            let version = store::get(&tx, id)?;
            let history = store::history(&tx, &version.ticket_id)?;
            Ok((version, history))
        })
        .await?;
    let (plan, diagrams) = markdown::render(&version.plan);
    let mut response =
        render_review(&version, &history, plan, diagrams, reviewer.as_deref()).into_response();
    if diagrams {
        response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src data:; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        ));
    }
    Ok(response)
}

fn render_review(
    version: &Version,
    history: &[store::VersionEntry],
    plan: Markup,
    diagrams: bool,
    reviewer: Option<&str>,
) -> Html<String> {
    let current = version.version == version.current_version;
    let pending = current && version.decision == Decision::Pending;
    let cancellable = current && !matches!(version.decision, Decision::Cancelled { .. });
    let review = version
        .previous_decision
        .as_ref()
        .unwrap_or(&version.decision);
    let (_, status, variant) = match version.decision {
        Decision::Pending if !current => ("", "Superseded", "outline"),
        Decision::Pending => REVIEW_STATES[0],
        Decision::Approved => REVIEW_STATES[1],
        Decision::ChangesRequested { .. } => REVIEW_STATES[2],
        Decision::Cancelled { .. } => REVIEW_STATES[3],
    };
    let key = version
        .kaneo
        .ticket_key
        .as_deref()
        .unwrap_or(&version.ticket_id);
    let title = version
        .kaneo
        .title
        .as_deref()
        .or_else(|| version.plan.lines().next()?.trim().strip_prefix("# "))
        .unwrap_or(key);
    let repo = crate::git::repository(&version.workspace.repo);
    let git_commit = version.workspace.commit.as_deref();
    let path = format!("/reviews/{}", version.version);
    layout(
        title,
        html! {
            header.review-header {
                div.review-title {
                    h1 { (title) }
                    span.badge data-variant=(variant) { (status) }
                    span.badge data-variant="outline" { "Version " (version.number) }
                }
                div.review-meta.review-context {
                    @if let Some(url) = version.kaneo.url.as_deref().filter(|url| store::http_url(url)) {
                        a href=(url) { (key) }
                    } @else if key != title {
                        span { (key) }
                    }
                    (repository_link(&repo))
                    @if let Some(board) = version.kaneo.board_name.as_ref().or(version.kaneo.board_id.as_ref()) { span { (board) } }
                    @if let Some(branch) = &version.workspace.branch { code { (branch) } }
                    @if let Some(commit) = git_commit { code title=(commit) { (commit.get(..8).unwrap_or(commit)) } }
                }
                p.review-meta {
                    "Requested by "
                    @if let Some(requester) = &version.requester {
                        (requester.name) " (" (requester.email) ")"
                    } @else {
                        (version.submitted_by.as_deref().unwrap_or("unknown")) " (legacy)"
                    }
                    @if let Some(reviewer) = &version.reviewed_by { " · Reviewed by " (reviewer) }
                }
                p.review-meta {
                    "Created by "
                    @if let Some(agent) = &version.agent {
                        (agent.name) " " (agent.version)
                        @if let Some(model) = &agent.model { " · " (model) }
                    } @else { "Unknown agent (legacy)" }
                }
            }
            @if !current {
                section.card.notice aria-label="Older version" {
                    header {
                        h2 { "This version is read-only" }
                        a.card-action.btn href=(format!("/reviews/{}", version.current_version)) data-variant="outline" data-size="sm" {
                            "Open current version"
                        }
                    }
                }
            }
            div.review-grid {
                article.card aria-labelledby="plan" {
                    header { h2 id="plan" { "Implementation plan" } }
                    div.plan-markdown { (plan) }
                }
                @if history.len() > 1 || cancellable || !matches!(review, Decision::Pending) || matches!(version.decision, Decision::Cancelled { .. }) {
                    div.review-aside.review-sidebar {
                        @if let Decision::Cancelled { by, at, reason } = &version.decision {
                            section.card aria-labelledby="cancelled" {
                                header {
                                    h2 id="cancelled" { "Plan cancelled" }
                                    p { "Cancelled by " (by) " · " (at) " UTC" }
                                }
                                @if reason.is_some() || !matches!(review, Decision::Pending) {
                                    div {
                                        @if let Some(reason) = reason { p.plan-text { (reason) } }
                                        @if matches!(review, Decision::Approved) { p.review-meta { "Previously approved" } }
                                        @if matches!(review, Decision::ChangesRequested { .. }) { p.review-meta { "Changes were previously requested" } }
                                    }
                                }
                            }
                        }
                        @if let Decision::ChangesRequested { feedback } = review {
                            article.card aria-labelledby="feedback" {
                                header { h2 id="feedback" { "Reviewer feedback" } }
                                div.plan-text { (feedback) }
                            }
                        }
                        @if pending {
                            article.card aria-labelledby="decision" {
                                header {
                                    h2 id="decision" { "Your decision" }
                                    @if git_commit.is_some() {
                                        p { "Approval applies only to this version." }
                                    } @else {
                                        p { "This plan predates Git tracking. Request a Git-based revision to approve it." }
                                    }
                                }
                                div {
                                    form.decision-actions method="post" action=(format!("{path}/approve")) {
                                        div.field {
                                            label.label for="reviewer" { "Your Git name" }
                                            input.input id="reviewer" name="reviewer" required maxlength="120" autocomplete="name" value=(reviewer.unwrap_or_default()) aria-describedby="reviewer-help";
                                            p.review-meta id="reviewer-help" {
                                                @if reviewer.is_some() { "From the server’s Git config. Edit if needed." }
                                                @else { "Use the name from your Git config." }
                                            }
                                        }
                                        div.field {
                                            label.label for="feedback" { "What should change?" }
                                            textarea.textarea id="feedback" name="feedback" rows="4" maxlength="4096" aria-describedby="feedback-help" {}
                                            p.review-meta id="feedback-help" { "Required when requesting changes." }
                                        }
                                        div.review-buttons {
                                            button.btn type="submit" disabled[git_commit.is_none()] { "Approve version " (version.number) }
                                            button.btn type="submit" formaction=(format!("{path}/changes")) data-variant="outline" { "Request changes" }
                                        }
                                    }
                                }
                            }
                        }
                        @if history.len() > 1 {
                            (version_history(version, history))
                        }
                        @if cancellable {
                            details.card.cancel-panel {
                                summary { "Cancel plan" }
                                div {
                                    form.decision-actions method="post" action=(format!("{path}/cancel")) {
                                        p.review-meta { "This ends the plan and invalidates any approval. It won’t undo work already started." }
                                        div.field {
                                            label.label for="cancelled-by" { "Cancelling as" }
                                            input.input id="cancelled-by" name="actor" required maxlength="120" autocomplete="name" value=(reviewer.unwrap_or_default());
                                        }
                                        div.field {
                                            label.label for="cancel-reason" { "Reason (optional)" }
                                            textarea.textarea id="cancel-reason" name="reason" rows="3" maxlength="1024" {}
                                        }
                                        button.btn type="submit" data-variant="destructive" { "Confirm cancellation" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        diagrams,
    )
}

fn version_history(version: &Version, history: &[store::VersionEntry]) -> Markup {
    html! {
        nav.card aria-labelledby="version-history" {
            header { h2 id="version-history" { "Version history" } }
            div {
                ol.version-list {
                    @for entry in history {
                        @let latest = entry.id == version.current_version;
                        @let (_, label, variant) = if entry.state == "pending" && !latest {
                            ("", "Superseded", "outline")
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
                                @if latest { small.review-meta { "Latest" } }
                            }
                            span.badge data-variant=(variant) { (label) }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct ReviewForm {
    reviewer: String,
    #[serde(default)]
    feedback: String,
}

async fn approve(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Form(form): Form<ReviewForm>,
) -> Result<Redirect, WebError> {
    record(db, id, Decision::Approved, form.reviewer).await
}

async fn request_changes(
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

#[derive(Deserialize)]
struct CancellationForm {
    actor: String,
    #[serde(default)]
    reason: String,
}

async fn cancel(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Form(form): Form<CancellationForm>,
) -> Result<Redirect, WebError> {
    db.run(move |conn| store::cancel(conn, id, &form.actor, &form.reason))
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
                html! {
                    section.card.notice {
                        header {
                            h1 { "Review unavailable" }
                            p { (message) }
                        }
                    }
                },
                false,
            ),
        )
            .into_response()
    }
}
