use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use maud::html;
use serde::Deserialize;

use crate::{Fabro, markdown, page};

const MAX_PLAN: usize = 64 * 1024;

pub(crate) fn router() -> Router<Fabro> {
    Router::new().route("/runs/{id}/plan", get(view_fabro_plan))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanArtifact {
    schema_version: u32,
    title: String,
    markdown: String,
}

fn parse_artifact(bytes: &[u8]) -> Result<PlanArtifact, StatusCode> {
    let bad_artifact = StatusCode::BAD_GATEWAY;
    let mut artifact: PlanArtifact = serde_json::from_slice(bytes).map_err(|_| bad_artifact)?;
    if artifact.schema_version != 1
        || artifact.markdown.trim().is_empty()
        || artifact.markdown.len() > MAX_PLAN
        || artifact.title.trim().is_empty()
        || artifact.title.chars().count() > 200
        || artifact
            .title
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(bad_artifact);
    }
    artifact.title = artifact.title.trim().to_owned();
    Ok(artifact)
}

async fn view_fabro_plan(
    State(fabro): State<Fabro>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let artifacts = fabro.artifacts(&id).await?;
    let plan = artifacts.plan()?.ok_or(StatusCode::NOT_FOUND)?;
    let bytes = fabro.download(&id, plan, MAX_PLAN * 6 + 4096).await?;
    let artifact = parse_artifact(&bytes)?;
    Ok(render_plan(&artifact, &id, &fabro.link(&id)))
}

fn render_plan(artifact: &PlanArtifact, id: &str, fabro_run: &str) -> axum::response::Response {
    let title = &artifact.title;
    let (body, diagrams) = markdown::render(&artifact.markdown);
    let body = html! {
        main {
            header {
                (crate::routes::room::review_navigation(id))
                p.kicker { "Factory Next · Plan review" }
                h1 { (title) }
                p { "Approve or reject this plan " a href=(fabro_run) { "in Fabro" } "." }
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
        assert_eq!(plan.title, "Plan title");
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
