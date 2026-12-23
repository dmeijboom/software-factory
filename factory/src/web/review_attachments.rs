use std::collections::BTreeMap;

use axum::{
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use maud::{Markup, html};

use crate::{
    attachments, markdown,
    store::{Error, RunOwner, Store},
};

pub(super) async fn image(
    State(db): State<Store>,
    Path((version, position)): Path<(i64, i64)>,
) -> Result<Response, super::WebError> {
    image_response(db, RunOwner::Plan(version), position).await
}

pub(super) async fn revision_image(
    State(db): State<Store>,
    Path((revision, position)): Path<(i64, i64)>,
) -> Result<Response, super::WebError> {
    image_response(db, RunOwner::Revision(revision), position).await
}

async fn image_response(
    db: Store,
    owner: RunOwner,
    position: i64,
) -> Result<Response, super::WebError> {
    let (mime, data) = db
        .run(move |conn| attachments::image(conn, owner, position)?.ok_or(Error::NotFound))
        .await?;
    Ok((
        [
            (header::CONTENT_TYPE, mime.as_str()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        data,
    )
        .into_response())
}

#[derive(Default)]
pub(super) struct Documents {
    submitted: Vec<(i64, String)>,
    adrs: BTreeMap<String, String>,
}

impl Documents {
    pub(super) fn plan(conn: &rusqlite::Connection, version: i64) -> rusqlite::Result<Self> {
        use rusqlite::OptionalExtension;
        Ok(Self {
            submitted: attachments::markdown(conn, RunOwner::Plan(version))?,
            adrs: conn.query_row(
                "SELECT adr_references_json FROM checks WHERE plan_version_id = ?1 AND name = ?2 AND adr_references_json IS NOT NULL",
                rusqlite::params![version, crate::agent_config::ADR_REVIEW],
                |row| crate::checks::decode(row, 0),
            ).optional()?.unwrap_or_default(),
        })
    }

    pub(super) fn revision(conn: &rusqlite::Connection, id: i64) -> rusqlite::Result<Self> {
        Ok(Self {
            submitted: attachments::markdown(conn, RunOwner::Revision(id))?,
            ..Self::default()
        })
    }
}

fn document_link(name: &str, source: &str, diagrams: &mut bool) -> Markup {
    let (document, has_diagrams) = markdown::render(source);
    *diagrams |= has_diagrams;
    html! {
        details.plan-attachment-document {
            summary.plan-attachment-link title=(name) {
                span.plan-attachment-preview {
                    svg viewBox="0 0 24 24" aria-hidden="true" {
                        path d="M6 3h8l4 4v14H6z M14 3v5h4 M9 12h6 M9 16h6" {}
                    }
                }
                span.plan-attachment-name { (name) }
                span.visually-hidden { " (Markdown)" }
            }
            div.plan-markdown { (document) }
        }
    }
}

pub(super) fn overview(
    path: &str,
    summaries: &[attachments::Summary],
    documents: &Documents,
) -> (Markup, bool) {
    let mut diagrams = false;
    let markup = html! {
        @if !summaries.is_empty() || !documents.adrs.is_empty() {
            section.plan-attachments aria-labelledby="plan-attachments-heading" {
                h2 id="plan-attachments-heading" { "Links" }
                ul.plan-attachment-list {
                    @for (position, attachment) in summaries.iter().enumerate() {
                        li {
                            @if let Some(source) = documents.submitted.iter().find_map(|(index, source)| (*index == position as i64).then_some(source)) {
                                (document_link(&attachment.name, source, &mut diagrams))
                            } @else if let Some(url) = &attachment.url {
                                a.plan-attachment-link href=(url) rel="noreferrer" title=(&attachment.name) {
                                    span.plan-attachment-preview {
                                        svg viewBox="0 0 24 24" aria-hidden="true" {
                                            path d="M13 5h6v6 M19 5l-8 8 M10 5H5v14h14v-5" {}
                                        }
                                    }
                                    span.plan-attachment-name { (attachment.name) }
                                    span.visually-hidden { " (external link)" }
                                }
                            } @else {
                                @let src = format!("{path}/attachments/{position}");
                                a.plan-attachment-link href=(&src) title=(&attachment.name) {
                                    span.plan-attachment-preview {
                                        img.plan-attachment-thumbnail src=(&src) alt="" loading="lazy";
                                    }
                                    span.plan-attachment-name { (attachment.name) }
                                }
                            }
                        }
                    }
                    @for (path, source) in &documents.adrs {
                        li { (document_link(path, source, &mut diagrams)) }
                    }
                }
            }
        }
    };
    (markup, diagrams)
}

pub(super) fn changes(
    before: &[attachments::Attachment],
    after: &[attachments::Attachment],
) -> Markup {
    let mut changes = Vec::new();
    for item in after {
        match before
            .iter()
            .find(|old| old.summary.name == item.summary.name)
        {
            None => changes.push(("Added", &item.summary.name)),
            Some(old) if old != item => changes.push(("Replaced", &item.summary.name)),
            _ => {}
        }
    }
    for old in before {
        if !after
            .iter()
            .any(|item| item.summary.name == old.summary.name)
        {
            changes.push(("Removed", &old.summary.name));
        }
    }
    html! {
        @if !changes.is_empty() {
            section.plan-attachments aria-labelledby="attachment-changes-heading" {
                h2 id="attachment-changes-heading" { "Link changes" }
                ul {
                    @for (action, name) in changes {
                        li { strong { (action) ": " } (name) }
                    }
                }
            }
        }
    }
}
