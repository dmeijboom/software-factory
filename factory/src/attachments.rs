use std::collections::HashSet;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusqlite::{Connection, OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::store::{Error, RunOwner, http_url};

const MAX_BYTES: usize = 25 * 1024 * 1024;
// Base64 plus room for the plan, escaped Markdown, and the JSON-RPC envelope.
pub const MAX_REQUEST_BYTES: usize = 40 * 1024 * 1024;
const MAX_MARKDOWN_BYTES: usize = 65_536;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Input {
    Image {
        name: String,
        media_type: ImageType,
        /// Standard padded Base64 (not a data URL).
        base64: String,
    },
    Markdown {
        name: String,
        content: String,
    },
    Link {
        name: String,
        url: String,
    },
}

#[derive(Debug, Deserialize, JsonSchema)]
pub enum ImageType {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/webp")]
    Webp,
}

impl ImageType {
    fn mime(&self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    fn matches(&self, bytes: &[u8]) -> bool {
        match self {
            Self::Png => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            Self::Jpeg => bytes.starts_with(b"\xff\xd8\xff"),
            Self::Webp => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        }
    }
}

#[derive(Debug, Eq, PartialEq, JsonSchema, Serialize)]
pub struct Summary {
    pub name: String,
    pub media_type: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Attachment {
    pub summary: Summary,
    pub data: Option<Vec<u8>>,
}

pub fn validate(input: Vec<Input>) -> Result<Vec<Attachment>, Error> {
    if input.len() > 10 {
        return Err(Error::Invalid(
            "A submission supports at most 10 attachments.",
        ));
    }
    let mut total = 0;
    let mut names = HashSet::new();
    input.into_iter().map(|input| {
        let (name, media_type, url, data) = match input {
            Input::Image { name, media_type, base64 } => {
                if base64.len() > 4 * (MAX_BYTES - total).div_ceil(3) {
                    return Err(Error::Invalid("Attachment files can total at most 25 MiB."));
                }
                let bytes = STANDARD.decode(base64).map_err(|_| Error::Invalid("Image attachments require standard padded Base64."))?;
                if !media_type.matches(&bytes) {
                    return Err(Error::Invalid("Image content must match its PNG, JPEG, or WebP media type."));
                }
                (name, Some(media_type.mime().into()), None, Some(bytes))
            }
            Input::Markdown { name, content } => {
                if content.trim().is_empty() || content.len() > MAX_MARKDOWN_BYTES {
                    return Err(Error::Invalid("Markdown attachments must contain 1 to 65,536 bytes of Markdown."));
                }
                (name, Some("text/markdown".into()), None, Some(content.into_bytes()))
            }
            Input::Link { name, url } => {
                if url.len() > 4096 || !http_url(&url) {
                    return Err(Error::Invalid("Attachment links must be absolute HTTP(S) URLs without credentials, up to 4,096 bytes."));
                }
                (name, None, Some(url), None)
            }
        };
        let name = name.trim().to_owned();
        if name.is_empty() || name.len() > 160 || name.chars().any(char::is_control) || !names.insert(name.clone()) {
            return Err(Error::Invalid("Attachment names must be unique, nonempty, free of control characters, and at most 160 bytes."));
        }
        total += data.as_ref().map_or(0, Vec::len);
        if total > MAX_BYTES {
            return Err(Error::Invalid("Attachment files can total at most 25 MiB."));
        }
        Ok(Attachment { summary: Summary { name, media_type, url }, data })
    }).collect()
}

fn scope(owner: RunOwner) -> (&'static str, &'static str, i64) {
    match owner {
        RunOwner::Plan(id) => ("plan_attachments", "version_id", id),
        RunOwner::Revision(id) => ("revision_attachments", "revision_id", id),
    }
}

pub fn save(
    conn: &Connection,
    owner: RunOwner,
    attachments: &[Attachment],
) -> rusqlite::Result<()> {
    let (table, key, id) = scope(owner);
    let mut statement = conn.prepare(&format!(
        "INSERT INTO {table} ({key}, position, name, media_type, url, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
    ))?;
    for (position, attachment) in attachments.iter().enumerate() {
        let summary = &attachment.summary;
        statement.execute(params![
            id,
            position as i64,
            summary.name,
            summary.media_type,
            summary.url,
            attachment.data
        ])?;
    }
    Ok(())
}

fn summary(row: &Row<'_>) -> rusqlite::Result<Summary> {
    Ok(Summary {
        name: row.get(0)?,
        media_type: row.get(1)?,
        url: row.get(2)?,
    })
}

pub fn summaries(conn: &Connection, owner: RunOwner) -> rusqlite::Result<Vec<Summary>> {
    let (table, key, id) = scope(owner);
    conn.prepare(&format!(
        "SELECT name, media_type, url FROM {table} WHERE {key} = ?1 ORDER BY position"
    ))?
    .query_map([id], summary)?
    .collect()
}

pub fn list(conn: &Connection, owner: RunOwner) -> rusqlite::Result<Vec<Attachment>> {
    let (table, key, id) = scope(owner);
    conn.prepare(&format!(
        "SELECT name, media_type, url, data FROM {table} WHERE {key} = ?1 ORDER BY position"
    ))?
    .query_map([id], |row| {
        Ok(Attachment {
            summary: summary(row)?,
            data: row.get(3)?,
        })
    })?
    .collect()
}

pub fn markdown(conn: &Connection, owner: RunOwner) -> rusqlite::Result<Vec<(i64, String)>> {
    let (table, key, id) = scope(owner);
    conn.prepare(&format!("SELECT position, CAST(data AS TEXT) FROM {table} WHERE {key} = ?1 AND media_type = 'text/markdown'"))?
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
}

pub fn image(
    conn: &Connection,
    owner: RunOwner,
    position: i64,
) -> rusqlite::Result<Option<(String, Vec<u8>)>> {
    let (table, key, id) = scope(owner);
    conn.query_row(
        &format!(
            "SELECT media_type, data FROM {table} WHERE {key} = ?1 AND position = ?2
         AND media_type IN ('image/png', 'image/jpeg', 'image/webp')"
        ),
        params![id, position],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}
