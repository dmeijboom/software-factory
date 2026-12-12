use std::collections::{BTreeMap, BTreeSet};

use axum::{
    extract::{Query, State},
    response::Html,
};
use maud::{Markup, html};
use serde::Deserialize;

use crate::{
    store::{self, REVIEW_STATES, Store},
    web::{WebError, repository_link, review_layout, revision_history_disclosure},
};

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Filters {
    q: String,
    repo: String,
    board: String,
    state: String,
}

pub async fn home(
    State(db): State<Store>,
    Query(filters): Query<Filters>,
) -> Result<Html<String>, WebError> {
    let (plans, revisions) = db
        .run(|conn| {
            let tx = conn.transaction()?;
            Ok((
                store::directory(&tx)?,
                crate::revisions::histories(&tx, None)?,
            ))
        })
        .await?;
    let mut plans: Vec<_> = plans
        .into_iter()
        .map(|plan| {
            let repo = crate::git::repository(&plan.repo);
            (plan, repo)
        })
        .collect();
    let mut boards = BTreeMap::new();
    let mut repos = BTreeSet::new();
    for (plan, repo) in &plans {
        repos.insert(repo.name.clone());
        if let Some(id) = &plan.board_id {
            boards
                .entry(id.clone())
                .or_insert_with(|| plan.board_name.as_ref().unwrap_or(id).clone());
        }
    }
    let query = filters.q.trim().to_lowercase();
    let has_plans = !plans.is_empty();
    plans.retain(|(plan, repo)| {
        (filters.repo.is_empty() || repo.name == filters.repo)
            && (filters.board.is_empty() || plan.board_id.as_deref() == Some(&filters.board))
            && (filters.state.is_empty() || plan.state == filters.state)
            && (query.is_empty()
                || [
                    Some(plan.ticket_id.as_str()),
                    plan.ticket_key.as_deref(),
                    plan.title.as_deref(),
                    Some(repo.name.as_str()),
                    plan.board_name.as_deref(),
                    plan.requester.as_deref().or(plan.submitted_by.as_deref()),
                    plan.reviewed_by.as_deref(),
                    plan.agent.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|text| text.to_lowercase().contains(&query)))
    });
    Ok(review_layout(
        "Reviews",
        html! {
            header.review-title.directory-heading { h1 { "Reviews" } }
            @if has_plans {
                form.directory-filters method="get" action="/" aria-label="Filter reviews" {
                    div.field.directory-search {
                        label.label for="q" { "Search" }
                        input.input id="q" name="q" type="search" value=(filters.q) placeholder="Ticket, repository, or person";
                    }
                    div.field {
                        label.label for="repo" { "Repository" }
                        select.select id="repo" name="repo" {
                            option value="" { "All repos" }
                            @for repo in repos {
                                option selected[repo == filters.repo] value=(repo) { (repo) }
                            }
                        }
                    }
                    div.field {
                        label.label for="board" { "Kaneo board" }
                        select.select id="board" name="board" {
                            option value="" { "All boards" }
                            @for (id, name) in boards {
                                option selected[id == filters.board] value=(id) { (name) }
                            }
                        }
                    }
                    div.field {
                        label.label for="state" { "Plan status" }
                        select.select id="state" name="state" {
                            option value="" { "All statuses" }
                            @for (state, label, _) in REVIEW_STATES {
                                option selected[state == filters.state] value=(state) { (label) }
                            }
                        }
                    }
                    button.btn type="submit" { "Filter" }
                }
            }
            @if plans.is_empty() {
                section.card.notice {
                    header {
                        @if has_plans {
                            h2 { "No plans match these filters" }
                            p { a href="/" { "Clear filters" } }
                        } @else {
                            h2 { "No plans yet" }
                            p { "Submit a plan from Pi to start a review." }
                        }
                    }
                }
            } @else {
                p.directory-count.review-meta {
                    (plans.len()) " " @if plans.len() == 1 { "ticket" } @else { "tickets" }
                }
                div.directory-results {
                    div.directory-columns aria-hidden="true" {
                        span { "Ticket" }
                        span { "Plan" }
                        span { "Code review" }
                    }
                    ul.directory-list aria-label="Tickets" {
                        @for (plan, repo) in plans {
                            @let key = plan.ticket_key.as_deref().unwrap_or(&plan.ticket_id);
                            @let title = plan.title.as_deref().unwrap_or(key);
                            @let history = revisions.get(&plan.ticket_id).map(Vec::as_slice).unwrap_or_default();
                            li.directory-ticket {
                                header.directory-ticket-header {
                                    h2 { a href=(format!("/reviews/{}", plan.version)) { (title) } }
                                    div.review-meta.directory-ticket-context {
                                        @if key != title { span.directory-ticket-key { (key) } }
                                        (repository_link(&repo))
                                        @if let Some(board) = plan.board_name.as_ref().or(plan.board_id.as_ref()) { span { (board) } }
                                    }
                                }
                                section.directory-stage aria-label="Plan review" {
                                    h3 { "Plan" }
                                    div.directory-stage-line {
                                        a href=(format!("/reviews/{}", plan.version)) aria-label=(format!("Open plan version {} for {key}", plan.number)) { "Version " (plan.number) }
                                        (status_badge(&plan.state))
                                    }
                                }
                                section.directory-stage aria-label="Code review" {
                                    h3 { "Code review" }
                                    @if let Some(revision) = history.first() {
                                        div.directory-stage-line {
                                            a href=(format!("/revisions/{}", revision.id)) aria-label=(format!("Review code: revision {} for {key}", revision.number)) { "Revision " (revision.number) }
                                            (status_badge(&revision.state))
                                        }
                                        (revision_history_disclosure(history))
                                    } @else {
                                        p.review-meta { "No revision yet" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        false,
        "Overview",
    ))
}

fn status_badge(state: &str) -> Markup {
    let label = REVIEW_STATES
        .iter()
        .find(|(value, _, _)| *value == state)
        .map_or("Unknown", |(_, label, _)| *label);
    html! { span.directory-status data-state=(state) { (label) } }
}
