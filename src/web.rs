use axum::{
    Form, Router,
    extract::{Path, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use maud::{DOCTYPE, Markup, html};
use serde::Deserialize;

use crate::store::{self, Decision, Error, Store, Version};

pub fn router(store: Store, allowed_hosts: Vec<String>) -> Router {
    Router::new()
        .route("/", get(home))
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
        .layer(middleware::from_fn_with_state(
            allowed_hosts,
            review_browser,
        ))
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
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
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

fn layout(title: &str, content: Markup) -> Html<String> {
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

async fn home() -> Html<String> {
    layout(
        "Home",
        html! {
            section.card.notice {
                header {
                    h1 { "Review a plan" }
                    p { "Open the review link Pi returns when it submits a plan." }
                }
            }
        },
    )
}

async fn review(State(db): State<Store>, Path(id): Path<i64>) -> Result<Html<String>, WebError> {
    let version = db.run(move |conn| store::get(conn, id)).await?;
    Ok(render_review(&version))
}

fn render_review(version: &Version) -> Html<String> {
    let current = version.version == version.current_version;
    let pending = current && version.decision == Decision::Pending;
    let (status, variant) = match version.decision {
        Decision::Pending if !current => ("Superseded", "outline"),
        Decision::Pending => ("Pending review", "secondary"),
        Decision::Approved => ("Approved", "primary"),
        Decision::ChangesRequested { .. } => ("Changes requested", "outline"),
    };
    let path = format!("/reviews/{}", version.version);
    layout(
        &version.ticket_id,
        html! {
            header.review-header {
                div.review-title {
                    h1 { (version.ticket_id) }
                    span.badge data-variant=(variant) { (status) }
                    span.badge data-variant="outline" { "Version " (version.number) }
                }
                p.review-meta { (version.workspace.repo) " · JJ " code { (version.workspace.change_id) } }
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
                    div.plan-text { (version.plan) }
                }
                @if let Decision::ChangesRequested { feedback } = &version.decision {
                    article.card.review-aside aria-labelledby="feedback" {
                        header { h2 id="feedback" { "Reviewer feedback" } }
                        div.plan-text { (feedback) }
                    }
                }
                @if pending {
                    article.card.review-aside aria-labelledby="decision" {
                        header {
                            h2 id="decision" { "Your decision" }
                            p { "Approval applies only to this version." }
                        }
                        div.decision-actions {
                            form method="post" action=(format!("{path}/approve")) {
                                button.btn type="submit" { "Approve version " (version.number) }
                            }
                            form method="post" action=(format!("{path}/changes")) {
                                label.label for="feedback" { "What should change?" }
                                textarea.textarea id="feedback" name="feedback" rows="4" required maxlength="4096" {}
                                button.btn type="submit" data-variant="outline" { "Request changes" }
                            }
                        }
                    }
                }
            }
        },
    )
}

async fn approve(State(db): State<Store>, Path(id): Path<i64>) -> Result<Redirect, WebError> {
    record(db, id, Decision::Approved).await
}

#[derive(Deserialize)]
struct Feedback {
    feedback: String,
}

async fn request_changes(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Form(form): Form<Feedback>,
) -> Result<Redirect, WebError> {
    record(db, id, Decision::request_changes(&form.feedback)?).await
}

async fn record(db: Store, id: i64, decision: Decision) -> Result<Redirect, WebError> {
    db.run(move |conn| store::decide(conn, id, decision))
        .await?;
    Ok(Redirect::to(&format!("/reviews/{id}")))
}

struct WebError(Error);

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
            ),
        )
            .into_response()
    }
}
