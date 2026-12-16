use std::{convert::Infallible, time::Duration};

use axum::{
    extract::{Extension, Path, State},
    response::{
        Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::{Stream, stream};
use maud::{Markup, html};

use super::{WebError, changes};
use crate::{
    checks::{self, Check},
    store::{RunOwner, Store},
};

pub(super) fn view(path: &str, checks: &[Check], content: Markup) -> Markup {
    if !checks.iter().any(|check| check.status.pending()) {
        return content;
    }
    html! {
        p.review-meta id="live-checks-status" role="status" { "Connecting for live check updates…" }
        div id="live-checks" data-events=(format!("{path}/check-events")) { (content) }
        script src="/assets/live-checks.js" defer {}
    }
}

pub(super) async fn plan(
    State(db): State<Store>,
    Path(id): Path<i64>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, WebError> {
    events(db, id, false, false).await
}

pub(super) async fn revision(
    State(db): State<Store>,
    Path(id): Path<i64>,
    Extension(reviewer): Extension<Option<String>>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, WebError> {
    events(db, id, true, reviewer.is_some()).await
}

async fn events(
    db: Store,
    id: i64,
    revision: bool,
    reviewer: bool,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, WebError> {
    db.run(move |conn| {
        if revision {
            crate::revisions::get(conn, id)?;
        } else {
            crate::store::get(conn, id)?;
        }
        Ok(())
    })
    .await?;
    let mut timer = tokio::time::interval(Duration::from_secs(3));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    Ok(Sse::new(stream::unfold(
        (db, timer, None, false),
        move |(db, mut timer, previous, done)| async move {
            if done {
                return None;
            }
            loop {
                timer.tick().await;
                let previous = previous.clone();
                let updated = db
                    .run(move |conn| {
                        let owner = if revision {
                            RunOwner::Revision(id)
                        } else {
                            RunOwner::Plan(id)
                        };
                        let checks = checks::list(conn, owner)?;
                        let cursor = checks::cursor(&checks);
                        if previous.as_ref() == Some(&cursor) {
                            return Ok(None);
                        }
                        let done = !checks.iter().any(|check| check.status.pending());
                        let (content, approval_ready) = if revision {
                            let revision = crate::revisions::get(conn, id)?;
                            let issues = crate::finding_outcomes::list(conn, id)?;
                            let preview = checks
                                .iter()
                                .any(|check| {
                                    check.findings.iter().any(|finding| finding.path.is_some())
                                })
                                .then(|| revision.preview(&revision.base_sha, false))
                                .and_then(Result::ok);
                            let patch = preview.as_ref().map(super::diff::Patch::from_preview);
                            (
                                changes::review_checks(
                                    id,
                                    &revision,
                                    patch.as_ref(),
                                    &issues,
                                    reviewer,
                                ),
                                done && issues.iter().all(|issue| issue.outcome.is_some())
                                    && revision.can_decide(id),
                            )
                        } else {
                            (
                                changes::check_results(
                                    &checks,
                                    &format!("/reviews/{id}"),
                                    None,
                                    false,
                                    None,
                                ),
                                done,
                            )
                        };
                        Ok(Some((cursor, content.into_string(), done, approval_ready)))
                    })
                    .await;
                match updated {
                    Ok(Some((cursor, html, done, approval_ready))) => {
                        let event = Event::default()
                            .event(if done { "complete" } else { "checks" })
                            .data(
                                serde_json::json!({"html": html, "approval_ready": approval_ready})
                                    .to_string(),
                            );
                        return Some((Ok(event), (db, timer, Some(cursor), done)));
                    }
                    Ok(None) => (),
                    Err(error) => {
                        eprintln!("Live checks update failed: {error}");
                        return None;
                    }
                }
            }
        },
    ))
    .keep_alive(KeepAlive::default()))
}
