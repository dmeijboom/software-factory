use std::path::PathBuf;

use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use maud::html;
use serde::Deserialize;

use crate::{page, read_with_helper};

const MAX_DIFF: usize = 8 * 1024 * 1024;
const MAX_METADATA: usize = 4096;

pub(crate) fn router() -> Router<PathBuf> {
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

fn parse(bytes: &[u8]) -> Result<(Revision, &[u8]), StatusCode> {
    let bad_artifact = StatusCode::BAD_GATEWAY;
    let end = bytes.iter().position(|&b| b == b'\n').ok_or(bad_artifact)?;
    if end > MAX_METADATA {
        return Err(bad_artifact);
    }
    let revision: Revision = serde_json::from_slice(&bytes[..end]).map_err(|_| bad_artifact)?;
    let diff = &bytes[end + 1..];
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
    Ok((revision, diff))
}

async fn read(reader: PathBuf, id: String) -> Result<Vec<u8>, StatusCode> {
    read_with_helper(reader, id, "revision", MAX_METADATA + 1 + MAX_DIFF)
        .await?
        .ok_or(StatusCode::NOT_FOUND)
}

async fn view(
    State(reader): State<PathBuf>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    let bytes = read(reader, id.clone()).await?;
    let (revision, diff) = parse(&bytes)?;
    Ok(render(&id, &revision, diff))
}

fn render(id: &str, revision: &Revision, diff: &[u8]) -> Response {
    let body = html! {
        main.revision {
            header {
                p.kicker { "Factory Next · Code review" }
                h1 { "Review changes" }
                p.revision-commits {
                    span { "Base " code title=(&revision.base) { (&revision.base[..12]) } }
                    span { "Commit " code title=(&revision.head) { (&revision.head[..12]) } }
                }
                p { "Approve or reject this revision " a href=(format!("https://fabro.brainhive.nl/runs/{id}")) { "in Fabro" } "." }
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
    page("Review changes", body, &[])
}

async fn download(
    State(reader): State<PathBuf>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    let bytes = read(reader, id).await?;
    let (_, diff) = parse(&bytes)?;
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
        diff.to_vec(),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    fn artifact(base: &str, head: &str, size: usize, diff: &[u8]) -> Vec<u8> {
        let mut bytes = format!("{{\"schema_version\":1,\"base\":\"{base}\",\"head\":\"{head}\",\"diff_bytes\":{size}}}\n").into_bytes();
        bytes.extend_from_slice(diff);
        bytes
    }

    #[tokio::test]
    async fn renders_the_pinned_commits_and_escapes_the_diff() {
        let base = "a".repeat(40);
        let head = "b".repeat(40);
        let diff = b"-previous\n+<script>alert(1)</script>\n";
        let bytes = artifact(&base, &head, diff.len(), diff);
        let (revision, patch) = parse(&bytes).unwrap();
        assert_eq!(patch, diff);
        let response = render("01ARZ3NDEKTSV4RRFFQ69G5FAV", &revision, patch);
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
        assert!(parse(&artifact(&base, &head, 0, b"")).is_ok());
        assert!(parse(&artifact(&base, &head, 12, b"partial")).is_err());
        assert!(parse(&artifact("main", &head, 0, b"")).is_err());
        assert!(parse(&artifact(&base, &"b".repeat(64), 0, b"")).is_err());
    }
}
