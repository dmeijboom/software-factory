use axum::{
    Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use maud::html;
use serde::{Deserialize, Serialize};

use crate::{Plans, asset, page, valid_id};

pub(crate) fn router() -> Router<Plans> {
    Router::new()
        .route("/revisions/{id}", get(view))
        .route("/highlight.js", get(highlight))
        .route("/revision.js", get(script))
        .route("/revision-highlight.js", get(worker))
}

const MAX_REVISION: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct FileChange {
    path: String,
    status: String,
    diff: Option<String>,
    source: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Check {
    name: String,
    status: String,
    summary: String,
    #[serde(default)]
    findings: Vec<Finding>,
}

#[derive(Serialize, Deserialize)]
struct Finding {
    title: String,
    severity: String,
    disposition: String,
    evidence: String,
    change_evidence: Option<String>,
    path: Option<String>,
    line: Option<u32>,
}

#[derive(Serialize, Deserialize)]
struct Group {
    key: String,
    title: String,
    summary: String,
    actionable: bool,
    attempts: u32,
}

#[derive(Serialize, Deserialize)]
struct Revision {
    plan: String,
    base: String,
    head: String,
    status: String,
    verification: String,
    incomplete: bool,
    files: Vec<FileChange>,
    checks: Vec<Check>,
    groups: Vec<Group>,
}

fn sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Default, Deserialize)]
struct View {
    #[serde(default)]
    file: usize,
    #[serde(default)]
    source: bool,
}

async fn view(
    State(state): State<Plans>,
    Path(id): Path<String>,
    Query(query): Query<View>,
) -> Result<impl IntoResponse, StatusCode> {
    if !valid_id(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let path = state.root.join("revisions").join(format!("{id}.json"));
    let bytes = match tokio::fs::read(path).await {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let legacy = state.legacy.ok_or(StatusCode::NOT_FOUND)?;
            tokio::fs::read(legacy.join("revisions").join(format!("{id}.json")))
                .await
                .map_err(|_| StatusCode::NOT_FOUND)?
        }
        Err(_) => return Err(StatusCode::INTERNAL_SERVER_ERROR),
    };
    if bytes.len() > MAX_REVISION {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let revision: Revision =
        serde_json::from_slice(&bytes).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !sha(&revision.head) || !sha(&revision.base) || !valid_id(&revision.plan) {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let file = revision.files.get(query.file);
    if file.is_none() && !(revision.files.is_empty() && query.file == 0) {
        return Err(StatusCode::NOT_FOUND);
    }
    let short = &revision.head[..12];
    let body = html! {
        main.revision {
            header {
                p.kicker { "Factory Next · Code review" }
                h1 { "Review revision" }
                p { code title=(revision.head) { (short) } " · " (revision.status) " · " a href=(format!("/plans/{}", revision.plan)) { "Approved plan" } }
                p { "Approve, reject, or request changes in Fabro." }
            }
            @if revision.incomplete { p.revision-notice { "Some files or content were omitted from this bounded snapshot." } }
            details.markdown-disclosure {
                summary { "Checks and verification (" (revision.checks.len()) ")" }
                div.markdown-disclosure-body {
                    @if !revision.verification.is_empty() { p { strong { "Implementer’s verification: " } (revision.verification) } }
                    ul { @for check in &revision.checks { li {
                        strong { (&check.name) " · " (&check.status) } " — " (&check.summary)
                        @if !check.findings.is_empty() {
                            ul { @for finding in &check.findings { li {
                                strong { (&finding.title) } " · " (&finding.severity) " · " (finding.disposition.replace('_', " "))
                                @if let Some(path) = &finding.path {
                                    " · " code { (path) @if let Some(line) = finding.line { ":" (line) } }
                                }
                                p { (&finding.evidence) }
                                @if let Some(change) = &finding.change_evidence { p { (change) } }
                            } } }
                        }
                    } } }
                }
            }
            @if !revision.groups.is_empty() {
                section {
                    h2 { "Grouped findings" }
                    ul { @for group in &revision.groups { li {
                        strong { (&group.title) } " — " (&group.summary)
                        @if group.actionable { " · " (group.attempts) " automatic attempts" } @else { " · Follow-up" }
                    } } }
                }
            }
            @if let Some(file) = file {
            section.revision-changes {
                nav aria-label="Changed files" {
                    label for="revision-file-search" { "Find changed files" }
                    input type="search" id="revision-file-search" placeholder="Filter by path";
                    ul { @for (index, item) in revision.files.iter().enumerate() {
                        li { a href=(format!("?file={index}&source={}", query.source)) aria-current=[(index == query.file).then_some("page")] {
                            span aria-label="Status" { (&item.status) } " " (&item.path)
                        } }
                    } }
                }
                div.revision-code {
                    h2 { (&file.path) }
                    p { a href=(format!("?file={}&source=false", query.file)) { "Diff" } " · " a href=(format!("?file={}&source=true", query.file)) { "Source" } }
                    @if let Some(source) = if query.source { &file.source } else { &file.diff } {
                        form.file-browser-search hidden {
                            label for="revision-content-search" { "Find in file" }
                            input type="search" id="revision-content-search";
                            button type="submit" disabled { "Previous" }
                            button type="submit" disabled { "Next" }
                            output aria-live="polite" {}
                        }
                        pre.file-browser-code tabindex="0" {
                            code data-highlight-path=(if query.source { file.path.as_str() } else { "patch.diff" }) { (source) }
                        }
                    } @else { p { "Text is unavailable for this file on the selected view." } }
                }
            }
            } @else { p { "No file content is available for this revision." } }
        }
    };
    Ok(page("Revision review", body, &["/revision.js"]))
}

async fn highlight() -> impl IntoResponse {
    asset(
        "text/javascript",
        include_str!("../assets/highlight.min.js"),
    )
}
async fn script() -> impl IntoResponse {
    asset("text/javascript", include_str!("../assets/revision.js"))
}

async fn worker() -> impl IntoResponse {
    asset(
        "text/javascript",
        include_str!("../assets/revision-highlight.js"),
    )
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn review_urls_keep_their_own_commit_and_source() {
        let store = tempfile::tempdir().unwrap();
        let plan = "a".repeat(crate::ID_LENGTH);
        let revisions = store.path().join("revisions");
        std::fs::create_dir(&revisions).unwrap();
        let state = Plans {
            root: store.path().to_owned(),
            legacy: None,
        };
        let public = crate::viewer().with_state(state);
        let mut links = Vec::new();
        for (sha, source) in [("b", "first()"), ("c", "second() <script>")] {
            let draft = serde_json::json!({"plan":plan, "base":"a".repeat(40), "head":sha.repeat(40),
                "status":"Checks passed", "verification":"Tests passed", "incomplete":false,
                "files":[{"path":"app.rs", "status":"M", "source":source, "diff":"+ changed"}],
                "checks":[], "groups":[]});
            let id = sha.repeat(crate::ID_LENGTH);
            std::fs::write(revisions.join(format!("{id}.json")), draft.to_string()).unwrap();
            links.push(format!("/revisions/{id}"));
        }
        for (path, expected) in links.iter().zip(["first()", "second() &lt;script&gt;"]) {
            let response = public
                .clone()
                .oneshot(
                    Request::get(format!("{path}?source=true"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
            assert!(String::from_utf8_lossy(&bytes).contains(expected));
        }
    }
}
