use std::{convert::Infallible, time::Duration};

use axum::{
    Extension, Form,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Redirect, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::{Stream, stream};
use maud::{Markup, html};
use serde::Deserialize;

use crate::store::{Error, Store, validate_actor};
use crate::web::{WebError, components::reviewer_icon};

#[derive(PartialEq)]
pub(super) struct Message {
    id: i64,
    author: String,
    body: String,
    sent_at: String,
}

#[derive(PartialEq)]
pub(super) enum Entry {
    Message(Message),
    Activity(super::Activity),
}

impl Entry {
    fn timestamp(&self) -> &str {
        match self {
            Self::Message(message) => &message.sent_at,
            Self::Activity(activity) => &activity.at,
        }
    }
}

pub(super) async fn snapshot(db: &Store) -> Result<Vec<Entry>, Error> {
    db.run(|conn| {
        let tx = conn.transaction()?;
        let mut feed: Vec<_> = super::activity(&tx, None)?
            .into_iter().rev().map(Entry::Activity).collect();
        let mut query = tx.prepare(
            "SELECT id, author, body, sent_at FROM command_room_messages ORDER BY id DESC LIMIT 100",
        )?;
        let messages = query
            .query_map([], |row| Ok(Message {
                id: row.get(0)?,
                author: row.get(1)?,
                body: row.get(2)?,
                sent_at: row.get(3)?,
            }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        feed.extend(messages.into_iter().rev().map(Entry::Message));
        feed.sort_by(|left, right| left.timestamp().cmp(right.timestamp()));
        Ok(feed)
    }).await
}

pub(super) fn panel(feed: &[Entry], reviewer: Option<&str>) -> Markup {
    html! {
        section.card.command-room-panel.command-room-chat id="room-chat" aria-labelledby="room-chat-heading" {
            header {
                div.command-room-chat-heading {
                    h2 id="room-chat-heading" { "Room chat" }
                    (super::connection_status())
                }
                p.review-meta { "Messages and Factory activity" }
            }
            div.command-room-feed id="room-chat-feed" role="log" aria-label="Room timeline" data-events="/command-room/chat" {
                (render(feed))
            }
            @if let Some(reviewer) = reviewer {
                form.command-room-compose method="post" action="/command-room/chat" {
                    label.review-meta for="room-message" { "Message as " strong { (reviewer) } }
                    div {
                        textarea.textarea id="room-message" name="body" rows="2" maxlength="2000" required placeholder="Message the room…" {}
                        button.btn type="submit" { "Send" }
                    }
                    p.review-meta id="room-send-status" role="status" hidden {}
                }
            } @else {
                p.command-room-compose.review-meta { "Chat is read-only until a reviewer identity is configured." }
            }
        }
    }
}

fn render(feed: &[Entry]) -> Markup {
    html! {
        @if feed.is_empty() {
            p.command-room-panel-empty.review-meta { "No messages or activity yet." }
        }
        ul.command-room-messages {
            @for entry in feed {
                @match entry {
                    Entry::Activity(activity) => { (activity.render()) }
                    Entry::Message(message) => {
                        li data-entry=(format!("message-{}", message.id)) {
                            div.comment-avatar { (reviewer_icon()) }
                            div.command-room-message {
                                div.command-room-event {
                                    strong { (&message.author) }
                                    (crate::web::timestamp(&message.sent_at))
                                }
                                p.command-room-chat-text { (&message.body) }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Draft {
    body: String,
}

pub(crate) async fn send(
    State(db): State<Store>,
    Extension(reviewer): Extension<Option<String>>,
    headers: HeaderMap,
    Form(draft): Form<Draft>,
) -> Result<impl IntoResponse, WebError> {
    let reviewer = super::super::reviewer_identity(reviewer)?;
    db.run(move |conn| {
        let author = validate_actor(&reviewer)?;
        let body = draft.body.trim();
        if body.is_empty() || body.encode_utf16().count() > 2000 {
            return Err(Error::Invalid(
                "Enter a message between 1 and 2,000 characters.",
            ));
        }
        conn.execute(
            "INSERT INTO command_room_messages (author, body) VALUES (?1, ?2)",
            (author, body),
        )?;
        Ok(())
    })
    .await?;
    Ok(
        if headers
            .get(header::ACCEPT)
            .is_some_and(|accept| accept == "text/plain")
        {
            StatusCode::NO_CONTENT.into_response()
        } else {
            Redirect::to("/#room-chat").into_response()
        },
    )
}

pub(crate) async fn events(
    State(db): State<Store>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    Sse::new(stream::unfold(
        (db, timer, None),
        |(db, mut timer, previous)| async move {
            loop {
                timer.tick().await;
                let feed = match snapshot(&db).await {
                    Ok(messages) => messages,
                    Err(error) => {
                        eprintln!("Command Room chat update failed: {error}");
                        return None;
                    }
                };
                if previous.as_ref() != Some(&feed) {
                    let update = Event::default()
                        .event("chat")
                        .data(render(&feed).into_string());
                    return Some((Ok(update), (db, timer, Some(feed))));
                }
            }
        },
    ))
    .keep_alive(KeepAlive::default())
}
