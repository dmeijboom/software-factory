//! The planner's narrow MCP stdio endpoint. It stages a draft, never publishes it.

use std::{
    fs::File,
    io::{BufRead, Write},
    path::Path,
};

use anyhow::{Context, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Draft, MAX_PLAN};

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
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-03-26"),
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

pub fn serve(path: &Path, input: impl BufRead, mut output: impl Write) -> anyhow::Result<()> {
    for line in input.lines() {
        let response = match serde_json::from_str(&line?) {
            Ok(request) => handle(path, request),
            Err(_) => Some(
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Parse error"}}),
            ),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdio_submission_is_typed_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("submission.json");
        let draft = json!({"title": "Retry plan", "markdown": "A complete plan with no Markdown headings."});
        let call = |id, arguments| {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
                "name": "submit_plan_draft", "arguments": arguments
            }})
        };
        let input = [
            json!({"jsonrpc": "2.0", "id": 0, "method": "tools/list"}),
            call(1, json!({"title": "Missing body"})),
            call(2, draft.clone()),
            call(3, draft.clone()),
            call(
                4,
                json!({"title": "Retry plan", "markdown": "A different plan"}),
            ),
        ]
        .map(|message| message.to_string())
        .join("\n");
        let mut output = Vec::new();
        serve(&path, input.as_bytes(), &mut output).unwrap();
        let replies: Vec<Value> = output
            .lines()
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect();
        assert_eq!(
            replies[0]["result"]["tools"][0]["name"],
            "submit_plan_draft"
        );
        assert_eq!(replies[1]["result"]["isError"], true);
        assert_eq!(replies[2]["result"]["isError"], false);
        assert_eq!(replies[2]["result"], replies[3]["result"]);
        assert_eq!(replies[4]["result"]["isError"], true);
        assert_eq!(
            serde_json::from_reader::<_, Value>(File::open(path).unwrap()).unwrap(),
            draft
        );
    }
}
