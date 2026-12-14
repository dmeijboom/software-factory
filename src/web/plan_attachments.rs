use axum::{
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use maud::{Markup, html};

use crate::{
    attachments, markdown,
    store::{Error, Store, Version},
};

pub(super) async fn image(
    State(db): State<Store>,
    Path((version, position)): Path<(i64, i64)>,
) -> Result<Response, super::WebError> {
    let (mime, data) = db
        .run(move |conn| attachments::image(conn, version, position)?.ok_or(Error::NotFound))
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

pub(super) fn overview(version: &Version, documents: &[(i64, String)]) -> (Markup, bool) {
    let mut diagrams = false;
    let markup = html! {
        @if !version.attachments.is_empty() {
            section.plan-attachments aria-labelledby="plan-attachments-heading" {
                h2 id="plan-attachments-heading" { "Attachments" }
                ul.plan-attachment-list {
                    @for (position, attachment) in version.attachments.iter().enumerate() {
                        li {
                            @if let Some(source) = documents.iter().find_map(|(index, source)| (*index == position as i64).then_some(source)) {
                                @let document = {
                                    let (document, has_diagrams) = markdown::render(source);
                                    diagrams |= has_diagrams;
                                    document
                                };
                                details.plan-attachment-document {
                                    summary.plan-attachment-tile title=(&attachment.name) {
                                        span.plan-attachment-preview {
                                            svg viewBox="0 0 24 24" aria-hidden="true" {
                                                path d="M6 3h8l4 4v14H6z M14 3v5h4 M9 12h6 M9 16h6" {}
                                            }
                                        }
                                        span.plan-attachment-name { (attachment.name) }
                                        span.visually-hidden { " (Markdown)" }
                                    }
                                    div.plan-markdown { (document) }
                                }
                            } @else if let Some(url) = &attachment.url {
                                a.plan-attachment-tile href=(url) rel="noreferrer" title=(&attachment.name) {
                                    span.plan-attachment-preview {
                                        svg viewBox="0 0 24 24" aria-hidden="true" {
                                            path d="M13 5h6v6 M19 5l-8 8 M10 5H5v14h14v-5" {}
                                        }
                                    }
                                    span.plan-attachment-name { (attachment.name) }
                                    span.visually-hidden { " (external link)" }
                                }
                            } @else {
                                @let src = format!("/reviews/{}/attachments/{position}", version.version);
                                a.plan-attachment-tile href=(&src) title=(&attachment.name) {
                                    span.plan-attachment-preview {
                                        img.plan-attachment-thumbnail src=(&src) alt="" loading="lazy";
                                    }
                                    span.plan-attachment-name { (attachment.name) }
                                }
                            }
                        }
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
                h2 id="attachment-changes-heading" { "Attachment changes" }
                ul {
                    @for (action, name) in changes {
                        li { strong { (action) ": " } (name) }
                    }
                }
            }
        }
    }
}
