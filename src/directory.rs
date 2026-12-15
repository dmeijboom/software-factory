use std::collections::{BTreeMap, BTreeSet};

use axum::{
    extract::{Query, State},
    response::Html,
};
use maud::{Markup, html};
use serde::Deserialize;

use crate::{
    store::{self, REVIEW_STATES, Store},
    web::{
        WebError,
        components::{ButtonStyle, button_link, card, submit_button},
        repository_link, review_layout,
    },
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
    let (plans, revisions, adopted, planless) = db
        .run(|conn| {
            let tx = conn.transaction()?;
            let planless = tx.prepare("SELECT t.id, t.repo, r.id FROM tickets t JOIN changes c ON c.ticket_id = t.id
                JOIN revisions r ON r.id = (SELECT id FROM revisions WHERE change_id = c.id ORDER BY number DESC LIMIT 1)
                WHERE r.workflow_ticket_id = t.id ORDER BY c.id DESC")?
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter().map(|(ticket, repo, id)| Ok((ticket, repo, crate::revisions::status(&tx, id)?)))
                .collect::<Result<Vec<_>, crate::store::Error>>()?;
            Ok((
                store::directory(&tx)?,
                crate::revisions::histories(&tx, None)?,
                crate::adoption::directory(&tx)?,
                planless,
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
    for (_, repo, source) in &adopted {
        repos.insert(crate::git::repository(repo).name);
        if let Some(id) = &source.kaneo.board_id {
            boards
                .entry(id.clone())
                .or_insert_with(|| source.kaneo.board_name.as_ref().unwrap_or(id).clone());
        }
    }
    let query = filters.q.trim().to_lowercase();
    let has_reviews = !plans.is_empty() || !adopted.is_empty() || !planless.is_empty();
    let planless: Vec<_> = planless
        .into_iter()
        .filter_map(|(ticket, repo, revision)| {
            let repo = crate::git::repository(&repo);
            repos.insert(repo.name.clone());
            ((filters.repo.is_empty() || filters.repo == repo.name)
                && filters.board.is_empty()
                && (filters.state.is_empty() || filters.state == revision.decision.status())
                && (ticket.to_lowercase().contains(&query)
                    || repo.name.to_lowercase().contains(&query)))
            .then_some((ticket, repo, revision))
        })
        .collect();
    let adopted: Vec<_> = adopted
        .into_iter()
        .filter_map(|(ticket, repo, source)| {
            let revision = revisions.get(&ticket)?.first()?;
            let repo = crate::git::repository(&repo);
            ((filters.repo.is_empty() || filters.repo == repo.name)
                && (filters.board.is_empty()
                    || source.kaneo.board_id.as_deref() == Some(&filters.board))
                && (filters.state.is_empty() || filters.state == revision.state)
                && [
                    ticket.as_str(),
                    source.kaneo.ticket_key.as_deref().unwrap_or_default(),
                    &repo.name,
                    &source.title,
                    &source.pr_url,
                ]
                .iter()
                .any(|value| value.to_lowercase().contains(&query)))
            .then_some((ticket, repo, source, revision))
        })
        .collect();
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
    let (completed, plans): (Vec<_>, Vec<_>) =
        plans.into_iter().partition(|(plan, _)| plan.completed);
    let (planless_completed, planless): (Vec<_>, Vec<_>) = planless
        .into_iter()
        .partition(|(_, _, revision)| matches!(revision.stage, "approved" | "complete"));
    let completed_count = completed.len() + planless_completed.len();
    let active_count = plans.len() + adopted.len() + planless.len();
    let filtered = !query.is_empty()
        || !filters.repo.is_empty()
        || !filters.board.is_empty()
        || !filters.state.is_empty();
    Ok(review_layout(
        "Reviews",
        html! {
            header.review-title.directory-heading {
                h1 { "Reviews" }
                (button_link("Adopt GitHub PR", "/adopt", None))
            }
            @if has_reviews {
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
                        label.label for="state" { "Review status" }
                        select.select id="state" name="state" {
                            option value="" { "All statuses" }
                            @for (state, label, _) in REVIEW_STATES {
                                option selected[state == filters.state] value=(state) { (label) }
                            }
                        }
                    }
                    (submit_button("Filter", ButtonStyle::Primary, None, false))
                }
            }
            @if active_count == 0 && completed_count == 0 {
                (card(Some("notice"), None, html! {
                    @if has_reviews {
                        h2 { "No reviews match these filters" }
                        p { a href="/" { "Clear filters" } }
                    } @else {
                        h2 { "No reviews yet" }
                        p { "Submit a plan or revision from Pi, or adopt a GitHub PR to start a review." }
                    }
                }, html! {}))
            } @else if active_count > 0 {
                p.directory-count.review-meta {
                    (active_count) " active " @if active_count == 1 { "ticket" } @else { "tickets" }
                }
                div.directory-results {
                    div.directory-columns aria-hidden="true" {
                        span { "Ticket" }
                        span { "Plan" }
                        span { "Code review" }
                    }
                    ul.directory-list aria-label="Tickets" {
                        @for (ticket, repo, source, revision) in adopted {
                            li.directory-ticket {
                                header.directory-ticket-header {
                                    h2 { a href=(format!("/revisions/{}", revision.id)) { (source.title) } }
                                    div.review-meta.directory-ticket-context {
                                        span.directory-ticket-key { (source.kaneo.ticket_key.as_deref().unwrap_or(&ticket)) }
                                        (repository_link(&repo))
                                    }
                                }
                                section.directory-stage aria-label="GitHub provenance" {
                                    h3 { "Source" }
                                    a href=(source.pr_url) { "Adopted from GitHub" }
                                }
                                section.directory-stage aria-label="Code review" {
                                    h3 { "Code review" }
                                    div.directory-stage-line {
                                        a href=(format!("/revisions/{}", revision.id)) { "Revision " (revision.number) }
                                        (status_badge(&revision.state))
                                    }
                                }
                            }
                        }
                        @for (ticket, repo, revision) in planless {
                            (planless_row(&ticket, &repo, &revision))
                        }
                        @for (plan, repo) in plans {
                            (plan_row(&plan, &repo, revisions.get(&plan.ticket_id).and_then(|h| h.first())))
                        }
                    }
                }
            } @else { p.directory-count { "No reviews need attention" } }
            @if completed_count > 0 {
                p.directory-count.review-meta.completed-count {
                    (completed_count) " completed " @if completed_count == 1 { "ticket" } @else { "tickets" }
                }
                details.review-details.directory-completed open[filtered] {
                    summary { "Completed" }
                    ul.directory-list aria-label="Completed tickets" {
                        @for (ticket, repo, revision) in planless_completed { (planless_row(&ticket, &repo, &revision)) }
                        @for (plan, repo) in completed { (plan_row(&plan, &repo, revisions.get(&plan.ticket_id).and_then(|h| h.first()))) }
                    }
                }
            }
        },
        false,
        "Overview",
    ))
}

fn planless_row(
    ticket: &str,
    repo: &crate::git::Repository,
    revision: &crate::revisions::Status,
) -> Markup {
    let href = format!("/revisions/{}", revision.revision_id);
    html! {
        li.directory-ticket {
            header.directory-ticket-header {
                h2 { a href=(&href) { (ticket) } }
                div.review-meta.directory-ticket-context { (repository_link(repo)) }
            }
            section.directory-stage aria-label="Plan" {
                h3 { "Plan" }
                p.review-meta { "Not required" }
            }
            section.directory-stage aria-label="Code review" {
                h3 { "Code review" }
                div.directory-stage-line {
                    a href=(&href) { "Revision " (revision.number) }
                    @if revision.stage == "complete" { span.directory-status { "Complete" } }
                    @else { (status_badge(revision.decision.status())) }
                }
            }
        }
    }
}

fn plan_row(
    plan: &store::PlanSummary,
    repo: &crate::git::Repository,
    revision: Option<&crate::revisions::Entry>,
) -> Markup {
    html! {
        @let key = plan.ticket_key.as_deref().unwrap_or(&plan.ticket_id);
        @let title = plan.title.as_deref().unwrap_or(key);
        li.directory-ticket {
            header.directory-ticket-header {
                h2 { a href=(format!("/reviews/{}", plan.version)) { (title) } }
                div.review-meta.directory-ticket-context {
                    @if key != title { span.directory-ticket-key { (key) } }
                    (repository_link(repo))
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
                @if let Some(revision) = revision {
                    div.directory-stage-line {
                        a href=(format!("/revisions/{}", revision.id)) aria-label=(format!("Review code: revision {} for {key}", revision.number)) { "Revision " (revision.number) }
                        (status_badge(&revision.state))
                    }
                } @else {
                    p.review-meta { "No revision yet" }
                }
            }
        }
    }
}

fn status_badge(state: &str) -> Markup {
    let label = REVIEW_STATES
        .iter()
        .find(|(value, _, _)| *value == state)
        .map_or("Unknown", |(_, label, _)| *label);
    html! { span.directory-status data-state=(state) { (label) } }
}
