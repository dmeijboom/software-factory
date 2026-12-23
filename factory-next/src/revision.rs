use axum::{
    Json,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use maud::html;
use serde::{Deserialize, Serialize};

use crate::{ID_LENGTH, Plans, asset, page, read_plan, valid_id};

pub const MAX_REVISION: usize = 8 * 1024 * 1024;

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
pub struct Revision {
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

pub async fn publish(
    State(state): State<Plans>,
    Json(revision): Json<Revision>,
) -> Result<impl IntoResponse, StatusCode> {
    if !valid_id(&revision.plan)
        || !sha(&revision.base)
        || !sha(&revision.head)
        || revision.base == revision.head
        || (revision.files.is_empty() && revision.status != "Needs human review")
        || revision.files.len() > 200
        || !matches!(
            revision.status.as_str(),
            "Checks passed" | "Changes requested" | "Needs human review"
        )
        || revision
            .files
            .iter()
            .any(|file| file.path.is_empty() || file.path.chars().any(|c| c == '\0'))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    read_plan(state.clone(), revision.plan.clone()).await?;
    let url = tokio::task::spawn_blocking(move || {
        let root = state.root.join("revisions");
        std::fs::create_dir_all(&root)?;
        let mut file = tempfile::Builder::new()
            .prefix("")
            .suffix(".json")
            .rand_bytes(ID_LENGTH)
            .tempfile_in(root)?;
        serde_json::to_writer(&mut file, &revision)?;
        let (_, path) = file.keep()?;
        Ok::<_, anyhow::Error>(format!(
            "{}/revisions/{}",
            state.origin,
            path.file_stem().unwrap_or_default().to_string_lossy()
        ))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .map_err(|error| {
        eprintln!("Could not save revision: {error}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        url,
    ))
}

#[derive(Default, Deserialize)]
pub struct View {
    #[serde(default)]
    file: usize,
    #[serde(default)]
    source: bool,
}

pub async fn view(
    State(state): State<Plans>,
    Path(id): Path<String>,
    Query(query): Query<View>,
) -> Result<impl IntoResponse, StatusCode> {
    if !valid_id(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let path = state.root.join("revisions").join(format!("{id}.json"));
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        })?;
    let revision: Revision =
        serde_json::from_slice(&bytes).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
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

pub async fn highlight() -> impl IntoResponse {
    asset("text/javascript", include_str!("assets/highlight.min.js"))
}
pub async fn script() -> impl IntoResponse {
    asset("text/javascript", include_str!("assets/revision.js"))
}

pub async fn worker() -> impl IntoResponse {
    asset(
        "text/javascript",
        include_str!("assets/revision-highlight.js"),
    )
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::Request,
        routing::{get, post},
    };
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn review_urls_keep_their_own_commit_and_source() {
        let store = tempfile::tempdir().unwrap();
        let plan = "a".repeat(ID_LENGTH);
        std::fs::write(store.path().join(&plan), "Plan").unwrap();
        let state = Plans {
            root: store.path().to_owned(),
            origin: "http://viewer".into(),
        };
        let public = Router::new().route("/revisions/{id}", get(view));
        let local = public
            .clone()
            .route("/api/revisions", post(publish))
            .with_state(state.clone());
        let public = public.with_state(state);
        let mut links = Vec::new();
        for (sha, source) in [("b", "first()"), ("c", "second() <script>")] {
            let draft = serde_json::json!({"plan":plan, "base":"a".repeat(40), "head":sha.repeat(40),
                "status":"Checks passed", "verification":"Tests passed", "incomplete":false,
                "files":[{"path":"app.rs", "status":"M", "source":source, "diff":"+ changed"}],
                "checks":[], "groups":[]});
            let request = || {
                Request::post("/api/revisions")
                    .header("content-type", "application/json")
                    .body(Body::from(draft.to_string()))
                    .unwrap()
            };
            assert_eq!(
                public.clone().oneshot(request()).await.unwrap().status(),
                StatusCode::NOT_FOUND
            );
            let response = local.clone().oneshot(request()).await.unwrap();
            assert_eq!(response.status(), StatusCode::CREATED);
            let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
            links.push(String::from_utf8_lossy(&bytes).into_owned());
        }
        assert_ne!(links[0], links[1]);
        for (link, expected) in links.iter().zip(["first()", "second() &lt;script&gt;"]) {
            let path = link.strip_prefix("http://viewer").unwrap();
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
