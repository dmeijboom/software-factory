//! The planner's narrow MCP HTTP endpoint. It stages a draft, never publishes it.

use std::{fs::File, path::Path};

use anyhow::{Context, bail};
use axum::{
    Json,
    extract::{Path as RoutePath, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Draft, MAX_PLAN, Plans, valid_id};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    title: String,
    markdown: String,
}

fn stage(path: &Path, arguments: Value) -> anyhow::Result<()> {
    let Submission { title, markdown } =
        serde_json::from_value(arguments).context("Submit a title and Markdown body")?;
    let mut draft = Draft {
        title: Some(title),
        markdown,
    };
    draft.validate().map_err(anyhow::Error::msg)?;
    let parent = path
        .parent()
        .context("Stage path needs a parent directory")?;
    let file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file(), &draft)?;
    match file.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let saved: Draft = serde_json::from_reader(File::open(path)?)?;
            if draft != saved {
                bail!("A different draft was already staged for this turn");
            }
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

fn handle(path: &Path, request: Value) -> Option<Value> {
    let id = request.get("id")?;
    let params = &request["params"];
    let result = match request["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion": params["protocolVersion"].as_str().filter(|v| matches!(*v, "2025-03-26" | "2025-06-18" | "2025-11-25")).unwrap_or("2025-03-26"),
            "serverInfo": {"name": "factory_plan", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"tools": {}}
        }),
        Some("ping") => json!({}),
        Some("tools/list") => json!({"tools": [{
            "name": "submit_plan_draft",
            "description": "Stage one complete plan draft for human review. Does not edit the repository.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string", "minLength": 1, "maxLength": 200},
                    "markdown": {"type": "string", "minLength": 1, "maxLength": MAX_PLAN}
                },
                "required": ["title", "markdown"],
                "additionalProperties": false
            }
        }]}),
        Some("tools/call") if params["name"] == "submit_plan_draft" => {
            let (error, text) = match stage(path, params["arguments"].clone()) {
                Ok(()) => (
                    false,
                    "Draft staged. End the turn without resubmitting it in chat.".into(),
                ),
                Err(error) => (true, format!("{error:#}")),
            };
            json!({"isError": error, "content": [{"type": "text", "text": text}]})
        }
        _ => {
            return Some(
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}}),
            );
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub async fn http(
    State(state): State<Plans>,
    RoutePath(turn): RoutePath<String>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Result<impl IntoResponse, StatusCode> {
    if headers.contains_key("origin") {
        return Err(StatusCode::FORBIDDEN);
    }
    if !valid_id(&turn) {
        return Err(StatusCode::NOT_FOUND);
    }
    let directory = state.root.join("submissions").join(turn);
    if !tokio::fs::metadata(&directory)
        .await
        .is_ok_and(|entry| entry.is_dir())
    {
        return Err(StatusCode::NOT_FOUND);
    }
    let response =
        tokio::task::spawn_blocking(move || handle(&directory.join("draft.json"), request))
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(match response {
        Some(value) => Json(value).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submissions_are_typed_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.json");
        let draft = json!({"title": "Retry plan", "markdown": "A complete plan."});
        assert!(stage(&path, json!({"title": "Missing body"})).is_err());
        assert!(!path.exists());
        stage(&path, draft.clone()).unwrap();
        stage(&path, draft.clone()).unwrap();
        assert!(
            stage(
                &path,
                json!({"title": "Different", "markdown": "New body."})
            )
            .is_err()
        );
        assert_eq!(
            serde_json::from_reader::<_, Value>(File::open(path).unwrap()).unwrap(),
            draft
        );
    }
}
