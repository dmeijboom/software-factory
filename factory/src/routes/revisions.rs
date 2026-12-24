use super::findings::{Finding, render_findings};

use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use maud::html;
use serde::Deserialize;

use crate::{Fabro, page};

const MAX_DIFF: usize = 8 * 1024 * 1024;
const MAX_METADATA: usize = 4096;

pub(crate) fn router() -> Router<Fabro> {
    Router::new()
        .route("/runs/{id}/revision", get(view))
        .route("/runs/{id}/revision.diff", get(download))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    schema_version: u32,
    base: String,
    head: String,
    diff_bytes: usize,
}

#[derive(Deserialize)]
struct Review {
    schema_version: u32,
    base: String,
    head: String,
    status: String,
    reason: String,
    verification: String,
    incomplete: bool,
    checks: Vec<Check>,
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Check {
    name: String,
    status: String,
    summary: String,
    findings: Vec<Finding>,
}

#[derive(Deserialize)]
struct Group {
    key: String,
    title: String,
    summary: String,
    actionable: bool,
    attempts: u32,
    attempt_limit: u32,
}

#[derive(Deserialize)]
struct Approval {
    schema_version: u32,
    base: String,
    head: String,
}

fn parse(metadata: &[u8], diff: &[u8]) -> Result<Revision, StatusCode> {
    let bad_artifact = StatusCode::BAD_GATEWAY;
    let revision: Revision = serde_json::from_slice(metadata).map_err(|_| bad_artifact)?;
    let sha = |value: &str| {
        matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
    };
    if revision.schema_version != 1
        || !sha(&revision.base)
        || !sha(&revision.head)
        || revision.base.len() != revision.head.len()
        || diff.len() != revision.diff_bytes
        || diff.len() > MAX_DIFF
    {
        return Err(bad_artifact);
    }
    Ok(revision)
}

async fn read(
    fabro: &Fabro,
    id: &str,
    artifacts: &crate::fabro::Artifacts,
) -> Result<(Revision, Vec<u8>), StatusCode> {
    let (meta, diff) = artifacts.revision()?.ok_or(StatusCode::NOT_FOUND)?;
    let (metadata, diff) = tokio::try_join!(
        fabro.download(id, meta, MAX_METADATA),
        fabro.download(id, diff, MAX_DIFF),
    )?;
    Ok((parse(&metadata, &diff)?, diff))
}

async fn view(State(fabro): State<Fabro>, Path(id): Path<String>) -> Result<Response, StatusCode> {
    let artifacts = fabro.artifacts(&id).await?;
    let (meta, _) = artifacts.revision()?.ok_or(StatusCode::NOT_FOUND)?;
    let (revision, diff) = read(&fabro, &id, &artifacts).await?;
    let review = match artifacts.sibling(meta, "review-evidence/findings.json")? {
        Some(artifact) => {
            let bytes = fabro.download(&id, artifact, 2 * 1024 * 1024).await?;
            let review: Review =
                serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_GATEWAY)?;
            if review.schema_version != 1
                || review.base != revision.base
                || review.head != revision.head
            {
                return Err(StatusCode::BAD_GATEWAY);
            }
            Some(review)
        }
        None => None,
    };
    let approved = match artifacts.approval()? {
        Some(artifact) => {
            let bytes = fabro.download(&id, artifact, MAX_METADATA).await?;
            let approval: Approval =
                serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_GATEWAY)?;
            approval.schema_version == 1
                && approval.base == revision.base
                && approval.head == revision.head
        }
        None => false,
    };
    Ok(render(
        &id,
        &fabro.link(&id),
        &revision,
        &diff,
        review.as_ref(),
        approved,
    ))
}

fn render(
    id: &str,
    fabro_run: &str,
    revision: &Revision,
    diff: &[u8],
    review: Option<&Review>,
    approved: bool,
) -> Response {
    let body = html! {
        main.revision {
            header {
                (crate::routes::room::review_navigation(id))
                p.kicker { "Factory · Code review" }
                h1 { "Review changes" }
                p.revision-commits {
                    span { "Base " code title=(&revision.base) { (&revision.base[..12]) } }
                    span { "Commit " code title=(&revision.head) { (&revision.head[..12]) } }
                }
                @if approved {
                    p { "This exact commit was approved " a href=(fabro_run) { "in Fabro" } "." }
                } @else {
                    p { "Approve or reject this revision " a href=(fabro_run) { "in Fabro" } "." }
                }
            }
            @if let Some(review) = review {
                section.review-findings {
                    h2 { "Automated code review" }
                    p { strong { (&review.status) } @if !review.reason.is_empty() { ": " (&review.reason) } }
                    @if !review.verification.is_empty() {
                        details.markdown-disclosure { summary { "Implementation verification" } div.markdown-disclosure-body { p.review-evidence { (&review.verification) } } }
                    }
                    @if review.incomplete { p { "The reviewers received incomplete evidence." } }
                    @for group in &review.groups {
                        details.markdown-disclosure {
                            summary { (&group.title) }
                            div.markdown-disclosure-body {
                                p { (&group.summary) }
                                @if group.actionable { p { "Automatic attempts: " (group.attempts) " of " (group.attempt_limit) " · " code { (&group.key) } } }
                                @else { p { "Follow-up" } }
                            }
                        }
                    }
                    @for check in &review.checks {
                        details.markdown-disclosure {
                            summary { (&check.name) " · " (&check.status) }
                            div.markdown-disclosure-body { p { (&check.summary) } (render_findings(&check.findings)) }
                        }
                    }
                }
            }
            @if diff.is_empty() {
                p { "No changes between these commits." }
            } @else {
                section {
                    h2 { "Changes" }
                    p { a href=(format!("/runs/{id}/revision.diff")) { "Download patch" } }
                    pre.revision-diff tabindex="0" aria-label="Git diff" { code { (String::from_utf8_lossy(diff)) } }
                }
            }
        }
    };
    page("Review changes", "Code review", body, &[])
}

async fn download(
    State(fabro): State<Fabro>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    let artifacts = fabro.artifacts(&id).await?;
    let (_, diff) = read(&fabro, &id, &artifacts).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=revision.diff",
            ),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        diff,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    fn artifact(base: &str, head: &str, size: usize) -> Vec<u8> {
        serde_json::to_vec(
            &serde_json::json!({"schema_version":1,"base":base,"head":head,"diff_bytes":size}),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn renders_the_pinned_commits_and_escapes_the_diff() {
        let base = "a".repeat(40);
        let head = "b".repeat(40);
        let diff = b"-previous\n+<script>alert(1)</script>\n";
        let bytes = artifact(&base, &head, diff.len());
        let revision = parse(&bytes, diff).unwrap();
        let response = render(
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "https://fabro.example/runs/test",
            &revision,
            diff,
            None,
            false,
        );
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains(&format!("title=\"{base}\"")));
        assert!(html.contains(&format!("title=\"{head}\"")));
        assert!(html.contains("+&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<script>"));
    }

    #[test]
    fn rejects_invalid_metadata_and_partial_diff() {
        let base = "a".repeat(40);
        let head = "b".repeat(40);
        assert!(parse(&artifact(&base, &head, 0), b"").is_ok());
        assert!(parse(&artifact(&base, &head, 12), b"partial").is_err());
        assert!(parse(&artifact("main", &head, 0), b"").is_err());
        assert!(parse(&artifact(&base, &"b".repeat(64), 0), b"").is_err());
    }
}
