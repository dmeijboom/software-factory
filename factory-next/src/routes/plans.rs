use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use maud::html;
use serde::Deserialize;

use crate::{Draft, MAX_PLAN, Plans, markdown, page, read_with_helper, valid_id};

pub(crate) fn router() -> Router<Plans> {
    Router::new()
        .route("/plans/{id}", get(view))
        .route("/runs/{id}/plan", get(view_fabro_plan))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanArtifact {
    schema_version: u32,
    title: String,
    markdown: String,
}

fn parse_artifact(bytes: &[u8]) -> Result<Draft, StatusCode> {
    let bad_artifact = StatusCode::BAD_GATEWAY;
    let artifact: PlanArtifact = serde_json::from_slice(bytes).map_err(|_| bad_artifact)?;
    if artifact.schema_version != 1 {
        return Err(bad_artifact);
    }
    let mut draft = Draft {
        title: Some(artifact.title),
        markdown: artifact.markdown,
    };
    draft.validate().map_err(|_| bad_artifact)?;
    Ok(draft)
}

async fn view_fabro_plan(
    State(state): State<Plans>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let reader = state.fabro_plan_reader.ok_or(StatusCode::NOT_FOUND)?;
    let bytes = read_with_helper(reader, [id.clone()], MAX_PLAN * 6 + 4096)
        .await?
        .ok_or(StatusCode::NOT_FOUND)?;
    let draft = parse_artifact(&bytes)?;
    Ok(render_plan(
        &draft,
        Some(&format!("https://fabro.brainhive.nl/runs/{id}")),
    ))
}

async fn read_plan(state: Plans, id: String) -> Result<Draft, StatusCode> {
    if !valid_id(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    if let Some(bytes) = state
        .read_artifact("plans", &id, crate::MAX_PLAN * 6 + 4096)
        .await?
    {
        return serde_json::from_slice(&bytes).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
    }
    let legacy = state.legacy.ok_or(StatusCode::NOT_FOUND)?;
    match tokio::fs::read(legacy.join(format!("{id}.json"))).await {
        Ok(bytes) => {
            return serde_json::from_slice(&bytes).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
    let markdown = tokio::fs::read_to_string(legacy.join(id))
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        })?;
    Ok(Draft {
        title: None,
        markdown,
    })
}

async fn view(
    State(state): State<Plans>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let draft = read_plan(state, id).await?;
    Ok(render_plan(&draft, None))
}

fn render_plan(draft: &Draft, fabro_run: Option<&str>) -> axum::response::Response {
    let (title, markdown) = if let Some(title) = &draft.title {
        (title.as_str(), draft.markdown.as_str())
    } else {
        draft
            .markdown
            .split_once('\n')
            .and_then(|(heading, markdown)| Some((heading.strip_prefix("# ")?.trim(), markdown)))
            .filter(|(title, _)| !title.is_empty())
            .unwrap_or(("Plan review", &draft.markdown))
    };
    let (body, diagrams) = markdown::render(markdown);
    let body = html! {
        main {
            header {
                p.kicker { "Factory Next · Plan review" }
                h1 { (title) }
                @if let Some(url) = fabro_run {
                    p { "Approve or reject this plan " a href=(url) { "in Fabro" } "." }
                } @else {
                    p { "Approve, reject, or request changes in Fabro." }
                }
            }
            article.plan-markdown { (body) }
        }
    };
    let scripts: &[&str] = if diagrams {
        &["/mermaid.js", "/diagrams.js"]
    } else {
        &[]
    };
    page(title, body, scripts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fabro_plan_artifacts_are_versioned_and_bounded() {
        let plan =
            parse_artifact(br#"{"schema_version":1,"title":"Plan title","markdown":"Outline"}"#)
                .unwrap();
        assert_eq!(plan.title.as_deref(), Some("Plan title"));
        for invalid in [
            br#"{"schema_version":2,"title":"Plan title","markdown":"Outline"}"#.as_slice(),
            br#"{"schema_version":1,"title":"","markdown":"Outline"}"#,
            br#"{"schema_version":1,"title":"Plan title","markdown":"","other":true}"#,
            b"not JSON",
        ] {
            assert!(parse_artifact(invalid).is_err());
        }
        let oversized = serde_json::to_vec(&serde_json::json!({"schema_version":1,"title":"Example","markdown":"x".repeat(MAX_PLAN + 1)})).unwrap();
        assert!(parse_artifact(&oversized).is_err());
    }
}
