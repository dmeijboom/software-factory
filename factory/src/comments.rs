use rusqlite::{Connection, OptionalExtension, params};

use crate::store::{self, Error, RunOwner};

fn scope(owner: RunOwner) -> (&'static str, &'static str, &'static str, i64) {
    match owner {
        RunOwner::Plan(id) => ("plan_comments", "version_id", "versions", id),
        RunOwner::Revision(id) => ("revision_comments", "revision_id", "revisions", id),
    }
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct Comment {
    pub id: i64,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

pub fn add(conn: &Connection, owner: RunOwner, author: &str, body: &str) -> Result<i64, Error> {
    let author = store::validate_actor(author)?;
    if body.trim().is_empty() || body.len() > 4096 {
        return Err(Error::Invalid(
            "Supply a Markdown comment of 1–4,096 bytes.",
        ));
    }
    let (table, key, parent, id) = scope(owner);
    let rows = conn.execute(&format!("INSERT INTO {table} ({key}, author, body) SELECT id, ?2, ?3 FROM {parent} WHERE id = ?1"), params![id, author, body])?;
    if rows == 0 {
        return Err(Error::NotFound);
    }
    Ok(conn.last_insert_rowid())
}

pub fn list(conn: &Connection, owner: RunOwner) -> Result<Vec<Comment>, Error> {
    let (table, key, parent, id) = scope(owner);
    conn.query_row(
        &format!("SELECT 1 FROM {parent} WHERE id = ?1"),
        [id],
        |_| Ok(()),
    )
    .optional()?
    .ok_or(Error::NotFound)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT id, author, body, created_at FROM {table} WHERE {key} = ?1 ORDER BY id"
    ))?;
    Ok(stmt
        .query_map([id], |row| {
            Ok(Comment {
                id: row.get(0)?,
                author: row.get(1)?,
                body: row.get(2)?,
                created_at: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}
