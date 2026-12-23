use std::{path::Path, time::Duration};

use reqwest::{Client, Url};
use serde_json::{Value, json};
use tokio::{task::JoinHandle, time::sleep};

use super::{Activity, activity};
use crate::{
    harness::Harness,
    store::{Error, Store},
};

const WEBHOOK_ENV: &str = "AGENTS_SLACK_WEBHOOK_URL";

pub(crate) async fn start(
    db: &Store,
    base_url: &str,
    webhook_file: Option<&Path>,
) -> Option<JoinHandle<()>> {
    let value = match std::env::var(WEBHOOK_ENV) {
        Ok(value) if value.is_empty() => return None,
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => match tokio::fs::read_to_string(webhook_file?).await
        {
            Ok(value) => value,
            Err(error) => {
                eprintln!("Room chat Slack mirror disabled: could not read webhook file: {error}");
                return None;
            }
        },
        Err(std::env::VarError::NotUnicode(_)) => String::new(),
    };
    let Some(url) = webhook_url(value.trim()) else {
        eprintln!("Room chat Slack mirror disabled: expected a Slack incoming webhook URL.");
        return None;
    };
    let Ok(client) = client() else {
        eprintln!("Room chat Slack mirror disabled: could not initialize HTTP client.");
        return None;
    };
    let cursor = match latest(db).await {
        Ok(cursor) => cursor,
        Err(error) => {
            eprintln!("Room chat Slack mirror disabled: could not read activity: {error}");
            return None;
        }
    };
    eprintln!("Room chat Slack mirror enabled for new activity.");
    Some(tokio::spawn(mirror(
        db.clone(),
        base_url.to_owned(),
        client,
        url,
        cursor,
    )))
}

fn webhook_url(value: &str) -> Option<Url> {
    let path = value
        .strip_prefix("https://hooks.slack.com/services/")
        .or_else(|| value.strip_prefix("https://hooks.slack-gov.com/services/"))?;
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    (path.split('/').count() == 3 && path.split('/').all(valid))
        .then(|| Url::parse(value).ok())
        .flatten()
}

fn client() -> reqwest::Result<Client> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(5))
        .build()
}

async fn latest(db: &Store) -> Result<i64, Error> {
    db.run(|conn| {
        Ok(conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM command_room_activity",
            [],
            |row| row.get(0),
        )?)
    })
    .await
}

async fn mirror(db: Store, base_url: String, client: Client, url: Url, mut cursor: i64) {
    loop {
        match db.run(move |conn| activity(conn, Some(cursor))).await {
            Ok(items) if !items.is_empty() => {
                for item in items {
                    let response = client
                        .post(url.clone())
                        .json(&message(&item, &base_url))
                        .send()
                        .await;
                    // Request errors can include the secret URL; log only the event ID and status.
                    match response {
                        Ok(response) if response.status().is_success() => {}
                        Ok(response) => eprintln!(
                            "Room chat Slack delivery failed for event {} (HTTP {}).",
                            item.id,
                            response.status()
                        ),
                        Err(_) => eprintln!(
                            "Room chat Slack delivery failed for event {} (request failed).",
                            item.id
                        ),
                    }
                    cursor = item.id;
                    sleep(Duration::from_secs(1)).await;
                }
            }
            Ok(_) => sleep(Duration::from_secs(3)).await,
            Err(error) => {
                eprintln!("Room chat Slack activity read failed: {error}");
                sleep(Duration::from_secs(3)).await;
            }
        }
    }
}

fn message(item: &Activity, base_url: &str) -> Value {
    let actor = item
        .harness
        .as_deref()
        .map(|name| Harness::from_client(name).name)
        .or(item.reviewer.as_deref())
        .unwrap_or("Factory");
    let version = item.number.map(|n| format!(" · v{n}")).unwrap_or_default();
    let heading = format!("{}{version}", item.label);
    let title: String = item.title.chars().take(2900).collect();
    let context = format!("{} · {actor}", item.context);
    let mut details = Vec::new();
    if let Some(model) = &item.model {
        details.push(format!("Model · {model}"));
    }
    details.extend(
        item.outcomes
            .iter()
            .map(|(status, count)| format!("{count} {status}")),
    );
    let details = details.join(" · ");
    let mut text = format!("{heading}\n{title}\n{context}");
    let context: String = context.chars().take(1000).collect();
    let mut metadata = vec![json!({"type": "plain_text", "text": context})];
    if let Some(path) = &item.href {
        metadata
            .push(json!({"type": "mrkdwn", "text": format!("<{base_url}{path}|Open in Factory>")}));
    }
    let mut blocks = vec![
        json!({"type": "header", "text": {"type": "plain_text", "text": heading}}),
        json!({"type": "section", "text": {"type": "plain_text", "text": title}}),
        json!({"type": "context", "elements": metadata}),
    ];
    if !details.is_empty() {
        text.push('\n');
        text.push_str(&details);
        let details: String = details.chars().take(1500).collect();
        blocks.push(
            json!({"type": "context", "elements": [{"type": "plain_text", "text": details}]}),
        );
    }
    blocks.push(json!({"type": "divider"}));
    let text: String = text.chars().take(4000).collect();
    json!({"text": text, "mrkdwn": false, "blocks": blocks, "unfurl_links": false, "unfurl_media": false})
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::StatusCode, routing::post};
    use tokio::{net::TcpListener, sync::mpsc, time::timeout};

    #[test]
    fn accepts_only_slack_incoming_webhook_urls() {
        for (url, accepted) in [
            ("https://hooks.slack.com/services/T1/B1/token", true),
            ("https://hooks.slack-gov.com/services/T1/B1/token", true),
            ("http://hooks.slack.com/services/T1/B1/token", false),
            (
                "https://hooks.slack.com@other.test/services/T1/B1/token",
                false,
            ),
            (
                "https://hooks.slack.com/services/T1/B1/token?extra=1",
                false,
            ),
            ("https://hooks.slack.com/services/T1/../token", false),
        ] {
            assert_eq!(webhook_url(url).is_some(), accepted, "{url}");
        }
    }

    #[tokio::test]
    async fn posts_only_new_activity_in_order_even_if_a_delivery_fails() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path().join("room.db"))?;
        db.run(|conn| {
            conn.execute_batch(
                "INSERT INTO tickets (id, repo, root) VALUES ('TEST', 'org/repo', '/');
                INSERT INTO command_room_activity (ticket_id, label) VALUES ('TEST', 'Old event');",
            )?;
            Ok(())
        })
        .await?;
        let cursor = latest(&db).await?;
        db.run(|conn| {
            conn.execute_batch("INSERT INTO versions (ticket_id, number, plan, idempotency_key, ticket_title)
                VALUES ('TEST', 1, 'Plan', 'key', 'Review <!channel>');
                UPDATE versions SET state = 'approved', decided_at = CURRENT_TIMESTAMP WHERE id = 1;")?;
            Ok(())
        }).await?;

        let (sent, mut received) = mpsc::channel(4);
        let app = Router::new().route(
            "/webhook",
            post(move |Json(body): Json<Value>| {
                let sent = sent.clone();
                async move {
                    let failed = body["text"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("Plan submitted"));
                    let _ = sent.send(body).await;
                    if failed {
                        StatusCode::BAD_REQUEST
                    } else {
                        StatusCode::OK
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = Url::parse(&format!("http://{}/webhook", listener.local_addr()?))?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let worker = tokio::spawn(mirror(
            db,
            "http://factory.test:8401".into(),
            client()?,
            url,
            cursor,
        ));
        let first = timeout(Duration::from_secs(5), received.recv())
            .await?
            .ok_or_else(|| anyhow::anyhow!("no first delivery"))?;
        let second = timeout(Duration::from_secs(5), received.recv())
            .await?
            .ok_or_else(|| anyhow::anyhow!("no second delivery"))?;
        worker.abort();
        server.abort();

        assert_eq!(
            first["blocks"],
            json!([
                {"type": "header", "text": {"type": "plain_text", "text": "Plan submitted · v1"}},
                {"type": "section", "text": {"type": "plain_text", "text": "Review <!channel>"}},
                {"type": "context", "elements": [
                    {"type": "plain_text", "text": "org/repo · TEST · Factory"},
                    {"type": "mrkdwn", "text": "<http://factory.test:8401/reviews/1|Open in Factory>"}
                ]},
                {"type": "divider"}
            ])
        );
        assert_eq!(
            first["text"],
            "Plan submitted · v1\nReview <!channel>\norg/repo · TEST · Factory"
        );
        assert_eq!(first["unfurl_links"], false);
        assert!(
            second["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("Plan approved"))
        );
        Ok(())
    }
}
