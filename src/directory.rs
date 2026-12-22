use std::collections::{BTreeMap, BTreeSet};

use axum::{
    extract::{Query, State},
    response::Html,
};
use maud::{Markup, html};
use serde::Deserialize;

use crate::{
    revisions,
    store::{self, REVIEW_STATES, Store},
    web::{
        WebError,
        changes::review_status,
        components::{
            ButtonStyle, button_link, card, pull_request_link, status_pill, submit_button,
        },
        repository_link, review_tab,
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

impl Filters {
    pub(crate) fn active(&self) -> bool {
        !self.q.is_empty()
            || !self.repo.is_empty()
            || !self.board.is_empty()
            || !self.state.is_empty()
    }
}

struct CodeReview {
    id: i64,
    number: i64,
    decision: String,
    state: &'static str,
    label: &'static str,
    published_pr_url: Option<String>,
}

impl CodeReview {
    fn badge(&self) -> Markup {
        status_pill(self.state, self.label)
    }
}

pub(crate) async fn list_fragment(
    State(db): State<Store>,
    Query(filters): Query<Filters>,
) -> Result<Html<String>, WebError> {
    Ok(Html(render_list(db, filters).await?.into_string()))
}

pub(crate) async fn render_list(db: Store, filters: Filters) -> Result<Markup, WebError> {
    let (plans, revisions, adopted, planless) = db
        .run(|conn| {
            let tx = conn.transaction()?;
            let mut statement = tx.prepare("SELECT t.id, r.id,
                CASE WHEN r.workflow_ticket_id = t.id THEN t.repo END
                FROM tickets t JOIN changes c ON c.ticket_id = t.id
                JOIN revisions r ON r.id = (SELECT id FROM revisions WHERE change_id = c.id ORDER BY number DESC LIMIT 1)
                ORDER BY c.id DESC")?;
            let mut revisions = BTreeMap::new();
            let mut planless = Vec::new();
            for row in statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<String>>(2)?))
            })? {
                let (ticket, id, planless_repo) = row?;
                let revision = revisions::get(&tx, id)?;
                let entry = revision.history.first().ok_or(store::Error::NotFound)?;
                let (state, label, _) = review_status(&revision, entry);
                let summary = CodeReview {
                    id,
                    number: entry.number,
                    decision: entry.state.clone(),
                    state,
                    label,
                    published_pr_url: entry.published_pr_url.clone(),
                };
                if let Some(repo) = planless_repo {
                    planless.push((ticket.clone(), repo));
                }
                revisions.insert(ticket, summary);
            }
            Ok((store::directory(&tx)?, revisions, crate::adoption::directory(&tx)?, planless))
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
        .filter_map(|(ticket, repo)| {
            let revision = revisions.get(&ticket)?;
            let repo = crate::git::repository(&repo);
            repos.insert(repo.name.clone());
            ((filters.repo.is_empty() || filters.repo == repo.name)
                && filters.board.is_empty()
                && (filters.state.is_empty() || filters.state == revision.decision)
                && (ticket.to_lowercase().contains(&query)
                    || repo.name.to_lowercase().contains(&query)))
            .then_some((ticket, repo, revision))
        })
        .collect();
    let adopted: Vec<_> = adopted
        .into_iter()
        .filter_map(|(ticket, repo, source)| {
            let revision = revisions.get(&ticket)?;
            let repo = crate::git::repository(&repo);
            ((filters.repo.is_empty() || filters.repo == repo.name)
                && (filters.board.is_empty()
                    || source.kaneo.board_id.as_deref() == Some(&filters.board))
                && (filters.state.is_empty() || filters.state == revision.decision)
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
    let (planless_completed, planless): (Vec<_>, Vec<_>) =
        planless.into_iter().partition(|(_, _, revision)| {
            revision.state == "complete"
                || (revision.state == "approved" && revision.published_pr_url.is_some())
        });
    let completed_count = completed.len() + planless_completed.len();
    let active_count = plans.len() + planless.len();
    let filtered = !query.is_empty()
        || !filters.repo.is_empty()
        || !filters.board.is_empty()
        || !filters.state.is_empty();
    Ok(html! {
        div data-room-list-content {
            header.review-title.directory-heading {
                h2 { "Reviews" }
                (button_link("Adopt GitHub PR", "/adopt", None))
            }
            @if has_reviews {
                form.directory-filters method="get" action="/" aria-label="Filter reviews" {
                    input type="hidden" name="view" value="list";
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
            @if active_count == 0 && completed_count == 0 && adopted.is_empty() {
                (card(Some("notice"), None, html! {
                    @if has_reviews {
                        h2 { "No reviews match these filters" }
                        p { a href="/?view=list" data-room-clear { "Clear filters" } }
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
                        @for (ticket, repo, revision) in planless {
                            (planless_row(&ticket, &repo, revision))
                        }
                        @for (plan, repo) in plans {
                            (plan_row(&plan, &repo, revisions.get(&plan.ticket_id)))
                        }
                    }
                }
            } @else if adopted.is_empty() { p.directory-count { "No reviews need attention" } }
            @if !adopted.is_empty() {
                p.directory-count.review-meta.directory-group-count {
                    (adopted.len()) " adopted " @if adopted.len() == 1 { "PR" } @else { "PRs" }
                }
                details.review-details.directory-group.directory-adopted open {
                    summary { "Adopted PRs" }
                    ul.directory-list aria-label="Adopted PRs" {
                        @for (ticket, repo, source, revision) in adopted {
                            li.directory-ticket {
                                header.directory-ticket-header {
                                    h2 { a href=(format!("/revisions/{}", revision.id)) { (source.title) } }
                                    div.review-meta.directory-ticket-context {
                                        span.directory-ticket-key { (source.kaneo.ticket_key.as_deref().unwrap_or(&ticket)) }
                                        (repository_link(&repo))
                                        (pull_request_link(Some(&source.pr_url)))
                                    }
                                }
                                section.directory-stage aria-label="Code review" {
                                    h3 { "Code review" }
                                    div.directory-stage-line {
                                        a href=(format!("/revisions/{}", revision.id)) { "Revision " (revision.number) }
                                        (revision.badge())
                                    }
                                }
                            }
                        }
                    }
                }
            }
            @if completed_count > 0 {
                p.directory-count.review-meta.directory-group-count {
                    (completed_count) " completed " @if completed_count == 1 { "ticket" } @else { "tickets" }
                }
                details.review-details.directory-group open[filtered] {
                    summary { "Completed" }
                    ul.directory-list aria-label="Completed tickets" {
                        @for (ticket, repo, revision) in planless_completed { (planless_row(&ticket, &repo, revision)) }
                        @for (plan, repo) in completed { (plan_row(&plan, &repo, revisions.get(&plan.ticket_id))) }
                    }
                }
            }
        }
    })
}

pub(crate) fn overview_header(board: bool) -> Markup {
    html! {
        header.review-title.directory-heading {
            h1 { "Reviews" }
            (button_link("Adopt GitHub PR", "/adopt", None))
        }
        nav.review-tabs.overview-tabs aria-label="Review views" {
            (review_tab("List", "/?view=list", !board, None))
            (review_tab("Board", "/workflows", board, None))
        }
    }
}

fn planless_row(ticket: &str, repo: &crate::git::Repository, revision: &CodeReview) -> Markup {
    let href = format!("/revisions/{}", revision.id);
    html! {
        li.directory-ticket {
            header.directory-ticket-header {
                h2 { a href=(&href) { (ticket) } }
                div.review-meta.directory-ticket-context {
                    (repository_link(repo))
                    (pull_request_link(revision.published_pr_url.as_deref()))
                    @if revision.published_pr_url.is_some() { a href=(format!("{href}?tab=retro")) { "Retro" } }
                }
            }
            section.directory-stage aria-label="Plan" {
                h3 { "Plan" }
                p.review-meta { "Not required" }
            }
            section.directory-stage aria-label="Code review" {
                h3 { "Code review" }
                div.directory-stage-line {
                    a href=(&href) { "Revision " (revision.number) }
                    (revision.badge())
                }
            }
        }
    }
}

fn plan_row(
    plan: &store::PlanSummary,
    repo: &crate::git::Repository,
    revision: Option<&CodeReview>,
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
                    (pull_request_link(revision.and_then(|review| review.published_pr_url.as_deref())))
                    @if let Some(revision) = revision.filter(|r| plan.completed && r.published_pr_url.is_some()) {
                        a href=(format!("/revisions/{}?tab=retro", revision.id)) { "Retro" }
                    }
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
                        (revision.badge())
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
    status_pill(state, label)
}
