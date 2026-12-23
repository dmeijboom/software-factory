use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use maud::html;

use crate::{Draft, Plans, markdown, page, valid_id};

pub(crate) fn router() -> Router<Plans> {
    Router::new().route("/plans/{id}", get(view))
}

async fn read_plan(state: Plans, id: String) -> Result<Draft, StatusCode> {
    if !valid_id(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let path = state.root.join("plans").join(format!("{id}.json"));
    match tokio::fs::read(path).await {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let legacy = state.legacy.ok_or(StatusCode::NOT_FOUND)?;
            match tokio::fs::read(legacy.join(format!("{id}.json"))).await {
                Ok(bytes) => {
                    return serde_json::from_slice(&bytes)
                        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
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
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn view(
    State(state): State<Plans>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let draft = read_plan(state, id).await?;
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
                p { "Approve, reject, or request changes in Fabro." }
            }
            article.plan-markdown { (body) }
        }
    };
    let scripts: &[&str] = if diagrams {
        &["/mermaid.js", "/diagrams.js"]
    } else {
        &[]
    };
    Ok(page(title, body, scripts))
}
