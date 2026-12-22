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

pub(super) async fn snapshot(db: &Store) -> Result<Vec<Message>, Error> {
    db.run(|conn| {
        let mut query = conn.prepare(
            "SELECT id, author, body, sent_at FROM command_room_messages ORDER BY id DESC LIMIT 100",
        )?;
        let mut messages = query
            .query_map([], |row| Ok(Message {
                id: row.get(0)?,
                author: row.get(1)?,
                body: row.get(2)?,
                sent_at: row.get(3)?,
            }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        messages.reverse();
        Ok(messages)
    }).await
}

pub(super) fn panel(messages: &[Message], reviewer: Option<&str>) -> Markup {
    html! {
        section.card.command-room-panel.command-room-chat id="room-chat" aria-labelledby="room-chat-heading" {
            header {
                h2 id="room-chat-heading" { "Room chat" }
                p.review-meta { "Shared with everyone in this Factory" }
            }
            div.command-room-feed id="room-chat-feed" role="log" aria-label="Chat messages" data-events="/command-room/chat" {
                (render(messages))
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

fn render(messages: &[Message]) -> Markup {
    html! {
        @if messages.is_empty() {
            p.command-room-panel-empty.review-meta { "No messages yet. Start the conversation." }
        } @else {
            ul.command-room-messages {
                @for message in messages {
                    li data-event-id=(message.id) {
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
            Redirect::to("/command-room#room-chat").into_response()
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
                let messages = match snapshot(&db).await {
                    Ok(messages) => messages,
                    Err(error) => {
                        eprintln!("Command Room chat update failed: {error}");
                        return None;
                    }
                };
                let latest = messages.last().map_or(0, |message| message.id);
                if previous != Some(latest) {
                    let update = Event::default()
                        .event("chat")
                        .data(render(&messages).into_string());
                    return Some((Ok(update), (db, timer, Some(latest))));
                }
            }
        },
    ))
    .keep_alive(KeepAlive::default())
}
