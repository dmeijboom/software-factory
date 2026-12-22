pub(super) mod chat;
pub(super) mod review;
pub(crate) mod slack;

use std::{convert::Infallible, time::Duration};

use axum::{
    Extension,
    extract::{Query, State},
    response::{
        Html, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::{Stream, stream};
use maud::{Markup, html};
use rusqlite::Connection;
use serde::Deserialize;

use crate::{
    checks::{Check, Status},
    revisions,
    store::{self, Decision, Error, Store},
    workflow::{self, Policy, Stage},
};

use super::{
    WebError,
    components::{badge, button_link, card, status_pill},
    review_layout,
};

#[derive(Deserialize)]
pub(super) struct RoomView {
    view: Option<String>,
}

pub(super) async fn page(
    State(db): State<Store>,
    Extension(reviewer): Extension<Option<String>>,
    Query(view): Query<RoomView>,
    Query(filters): Query<crate::directory::Filters>,
) -> Result<Html<String>, WebError> {
    let list_selected = view.view.as_deref() == Some("list") || filters.active();
    let room = snapshot(&db).await?;
    let feed = chat::snapshot(&db).await?;
    let list = crate::directory::render_list(db, filters).await?;
    Ok(review_layout(
        "Command Room",
        html! {
            div.command-room {
                header.command-room-heading {
                    h1 { "Command Room" }
                    (connection_status())
                }
                div.command-room-stage {
                    (live_view_with_visibility(room.render_stage(reviewer.is_some()), "/command-room/events", list_selected))
                    section.card.command-room-panel id="room-workflows" aria-labelledby="room-workflows-heading" hidden {
                        header { h2 id="room-workflows-heading" { "Workflow board" } }
                        div.command-room-workflow-scroll { (room.render_workflows()) }
                    }
                    section.card.command-room-panel id="room-list" aria-label="Review list" hidden[!list_selected] {
                        div.command-room-workflow-scroll { (list) }
                    }
                }
                nav.command-room-controls aria-label="Room controls" {
                    noscript { (button_link("Stage", "/", None)) (button_link("Workflow board", "/workflows", None)) (button_link("List", "/?view=list", None)) }
                    div.command-room-view-switch role="radiogroup" aria-label="Room view" hidden {
                        label {
                            input.visually-hidden type="radio" name="room-view" value="stage" aria-controls="command-room-board" checked[!list_selected];
                            span {
                                svg viewBox="0 0 24 24" aria-hidden="true" {
                                    rect x="3" y="4" width="18" height="16" rx="2" {}
                                    rect x="7" y="8" width="10" height="8" rx="1" {}
                                }
                                "Stage"
                            }
                        }
                        label {
                            input.visually-hidden type="radio" name="room-view" value="board" aria-controls="room-workflows";
                            span {
                                svg viewBox="0 0 24 24" aria-hidden="true" {
                                    rect x="3" y="4" width="18" height="16" rx="2" {}
                                    path d="M9 4v16m6-16v16" {}
                                }
                                "Board"
                            }
                        }
                        label {
                            input.visually-hidden type="radio" name="room-view" value="list" aria-controls="room-list" checked[list_selected];
                            span {
                                svg viewBox="0 0 24 24" aria-hidden="true" { path d="M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01" {} }
                                "List"
                            }
                        }
                    }
                    button.btn data-variant="outline" type="button" data-room-chat aria-controls="room-chat" aria-pressed="true" hidden {
                        svg viewBox="0 0 24 24" aria-hidden="true" { path d="M21 11.5a8.5 8.5 0 0 1-8.5 8.5H4l1.5-4A8.5 8.5 0 1 1 21 11.5Z" {} }
                        "Chat"
                    }
                }
                aside.command-room-dock aria-label="Room conversation" {
                    (chat::panel(&feed, reviewer.as_deref()))
                }
                p.visually-hidden id="room-decision-status" role="status" {}
                dialog.command-room-preview aria-labelledby="room-preview-title" {
                    header {
                        h2 id="room-preview-title" { "Review preview" }
                        form method="dialog" { button.btn type="submit" data-variant="outline" autofocus { "Close" } }
                    }
                    div.command-room-preview-content {}
                    footer { (full_review_link("/")) }
                }
            }
        },
        false,
        "Command Room",
    ))
}

fn full_review_link(href: &str) -> Markup {
    html! { a.command-room-full-review.command-room-review-link href=(href) { "Open full review" span aria-hidden="true" { "→" } } }
}

pub(super) async fn workflow_page(State(db): State<Store>) -> Result<Html<String>, WebError> {
    let board = snapshot(&db).await?.render_workflows();
    Ok(review_layout(
        "Reviews · Board",
        html! {
            (crate::directory::overview_header(true))
            (connection_status())
            (live_view(board, "/command-room/events?board=true"))
        },
        false,
        "Overview",
    ))
}

fn connection_status() -> Markup {
    html! {
        p.command-room-connection.review-meta id="command-room-connection" role="status" { "Snapshot · connecting for live updates…" }
    }
}

fn live_view(content: Markup, events: &str) -> Markup {
    live_view_with_visibility(content, events, false)
}

fn live_view_with_visibility(content: Markup, events: &str, hidden: bool) -> Markup {
    html! {
        noscript { p.review-meta { "Live updates require JavaScript. Reload for the latest snapshot." } }
        div id="command-room-board" data-events=(events) hidden[hidden] { (content) }
        script src="/assets/command-room.js" defer {}
    }
}

#[derive(Deserialize)]
pub(super) struct LiveView {
    #[serde(default)]
    board: bool,
}

pub(super) async fn events(
    State(db): State<Store>,
    Query(view): Query<LiveView>,
    Extension(reviewer): Extension<Option<String>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let has_reviewer = reviewer.is_some();
    let mut timer = tokio::time::interval(Duration::from_secs(3));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    Sse::new(stream::unfold(
        (db, timer, None),
        move |(db, mut timer, mut previous)| async move {
            loop {
                timer.tick().await;
                let board = match snapshot(&db).await {
                    Ok(board) => board,
                    Err(error) => {
                        eprintln!("Command Room update failed: {error}");
                        return None;
                    }
                };
                if previous.as_ref() != Some(&board) {
                    let content = if view.board {
                        board.render_workflows()
                    } else {
                        board.render(has_reviewer)
                    };
                    let event = Event::default().event("board").data(content.into_string());
                    previous = Some(board);
                    return Some((Ok(event), (db, timer, previous)));
                }
            }
        },
    ))
    .keep_alive(KeepAlive::default())
}

#[derive(PartialEq)]
struct Board {
    sessions: Vec<Session>,
}

#[derive(PartialEq)]
struct Activity {
    id: i64,
    label: String,
    harness: Option<String>,
    reviewer: Option<String>,
    context: String,
    model: Option<String>,
    outcomes: Vec<(String, i64)>,
    title: String,
    href: Option<String>,
    at: String,
    number: Option<i64>,
}

async fn snapshot(db: &Store) -> Result<Board, Error> {
    db.run(|conn| {
        let tx = conn.transaction()?;
        Ok(Board {
            sessions: sessions(&tx)?,
        })
    })
    .await
}

fn activity(conn: &Connection, after: Option<i64>) -> Result<Vec<Activity>, Error> {
    let order = if after.is_some() { "ASC" } else { "DESC" };
    let limit = if after.is_some() { 20 } else { 5 };
    let mut statement = conn.prepare(&format!(
        "SELECT a.label, COALESCE(r.title, json_extract(r.adoption_json, '$.title'),
        v.ticket_title, v.ticket_key, a.ticket_id), a.occurred_at, a.revision_id, a.plan_id, COALESCE(r.number, v.number),
        t.repo, COALESCE(v.ticket_key, a.ticket_id), p.agent_name, p.agent_model,
        CASE WHEN r.id IS NULL THEN v.reviewed_by ELSE r.reviewed_by END, a.id
        FROM command_room_activity a
        LEFT JOIN versions v ON v.id = a.plan_id
        LEFT JOIN revisions r ON r.id = a.revision_id
        JOIN tickets t ON t.id = a.ticket_id
        LEFT JOIN run_provenance p ON p.revision_id = r.id OR (r.id IS NULL AND p.plan_version_id = v.id)
        WHERE a.id > ?1 ORDER BY a.id {order} LIMIT ?2",
    ))?;
    let rows = statement.query_map((after.unwrap_or(0), limit), |row| {
        let revision: Option<i64> = row.get(3)?;
        let plan: Option<i64> = row.get(4)?;
        let label: String = row.get(0)?;
        let mut outcomes = Vec::new();
        let (harness, reviewer, model) = match label.as_str() {
            "Plan submitted" | "Revision submitted" => {
                let agent = row
                    .get::<_, Option<String>>(8)?
                    .filter(|s| !crate::harness::is_plan_review_bridge(s));
                (agent, None, row.get(9)?)
            }
            "Plan checks finished" | "Code checks finished" => {
                let mut query = conn.prepare(
                    "SELECT count(*), status FROM checks WHERE kind = 'agent'
                    AND (revision_id = ?1 OR plan_version_id = ?2) GROUP BY status ORDER BY status",
                )?;
                outcomes = query
                    .query_map((revision, plan.filter(|_| revision.is_none())), |r| {
                        Ok((r.get(1)?, r.get(0)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                (Some("pi".into()), None, None)
            }
            "Plan approved"
            | "Code approved"
            | "Plan changes requested"
            | "Code changes requested" => (None, row.get(10)?, None),
            _ => (None, None, None),
        };
        Ok(Activity {
            id: row.get(11)?,
            label,
            harness,
            reviewer,
            model,
            outcomes,
            context: format!(
                "{} · {}",
                crate::git::repository(&row.get::<_, String>(6)?).name,
                row.get::<_, String>(7)?
            ),
            title: row.get(1)?,
            at: row.get(2)?,
            number: row.get(5)?,
            href: revision
                .map(|id| format!("/revisions/{id}"))
                .or_else(|| plan.map(|id| format!("/reviews/{id}"))),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Board {
    fn render(&self, has_reviewer: bool) -> Markup {
        html! {
            (self.render_stage(has_reviewer))
            template id="room-workflows-update" { (self.render_workflows()) }
        }
    }

    fn render_stage(&self, has_reviewer: bool) -> Markup {
        let mut next = self
            .sessions
            .iter()
            .rev()
            .filter(|row| row.lane == Lane::Attention && row.status != "Ready to publish")
            .collect::<Vec<_>>();
        next.sort_by_key(|row| row.priority());
        html! {
            (card(Some("command-room-panel command-room-next-panel"), Some("command-room-next"), html! {
                h2 id="command-room-next" { "On stage" }
                (badge(next.len(), "outline", None))
            }, html! {
                div.command-room-focus-frame {
                    div.command-room-focus tabindex="0" role="region" aria-label="Stage review" {
                        @if next.is_empty() {
                            div.command-room-spotlight.command-room-idle {
                                span.command-room-idle-icon aria-hidden="true" { "✓" }
                                h3 { "All caught up" }
                                p.review-meta { "Nothing needs your attention right now." }
                            }
                        } @else {
                            @for row in &next {
                                article.command-room-spotlight data-spotlight=(&row.ticket) {
                                    div.command-room-review-content {
                                        (row.status_pill())
                                        h3 { (&row.title) }
                                        p.review-meta { (&row.context) }
                                        p.command-room-reason {
                                            @if let Some(title) = row.revision_title.as_ref().filter(|t| *t != &row.title) {
                                                @if row.status == "Review code" { "The current revision, “" (title) "”, is waiting for a review decision." }
                                                @else { "Revision: “" (title) "”. " (row.reason()) }
                                            } @else { (row.reason()) }
                                        }
                                        @if let Some((href, _)) = &row.link {
                                            div.command-room-review-links {
                                                @if let Some(review) = &row.review {
                                                    (button_link(if review.kind == "Plan" { "View plan" } else { "View changes" }, href, Some("command-room-action")))
                                                    (full_review_link(href))
                                                } @else { (button_link(row.action(), href, Some("command-room-action command-room-full-review"))) }
                                            }
                                            @if let Some(review) = &row.review && !review.checks.is_empty() {
                                                (review.render_results(href))
                                            }
                                        }
                                    }
                                    @if let Some(review) = &row.review {
                                        div.command-room-review-side {
                                            (review.render_metadata())
                                            @if matches!(row.status, "Review plan" | "Review code")
                                                && let Some((href, _)) = &row.link {
                                                (review::decision_form(href, has_reviewer, review.can_approve, review.notes_required))
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    button.btn.command-room-scroll-more type="button" data-variant="outline" data-room-scroll-more hidden {
                        "More below" span aria-hidden="true" { "↓" }
                    }
                }
                @if next.len() > 1 {
                    div.command-room-switcher hidden {
                        div.command-room-queue-heading {
                            h3 { "Action queue" }
                            div.command-room-pager hidden {
                                button.btn type="button" data-size="sm" data-variant="outline" data-step="-1" aria-label="Previous queue page" { "←" }
                                span.review-meta data-page-label role="status" {}
                                button.btn type="button" data-size="sm" data-variant="outline" data-step="1" aria-label="Next queue page" { "→" }
                            }
                        }
                        div.command-room-gallery {
                            @for row in &next {
                                button type="button" data-pick=(&row.ticket) title=(&row.title) {
                                    small { (row.status) }
                                    strong { (&row.title) }
                                    small.command-room-tile-context { (&row.context) }
                                }
                            }
                        }
                    }
                }
            }))
        }
    }

    fn render_workflows(&self) -> Markup {
        html! {
            div.command-room-grid data-room-panel="workflows" {
                @for (lane, heading, empty) in [
                    (Lane::Attention, "Needs you", "No decisions or blockers right now."),
                    (Lane::Active, "Agent activity", "No checks or revision rework in progress."),
                    (Lane::Waiting, "Awaiting submission", "No workflows awaiting a plan or revision."),
                ] {
                    @let rows = self.sessions.iter().filter(|row| row.lane == lane).collect::<Vec<_>>();
                    section.command-room-lane aria-label=(heading) {
                        h2 { (heading) " " (badge(rows.len(), "outline", None)) }
                        @if rows.is_empty() { p.command-room-empty.review-meta { (empty) } }
                        @for row in rows {
                            div data-workflow-ticket=(&row.ticket) data-workflow-status=(row.status) {
                                (card(Some("command-room-session"), None, html! {
                                    (row.status_pill())
                                    h3 { (row.revision_title.as_ref().unwrap_or(&row.title)) }
                                    p.review-meta { (&row.context) }
                                }, html! {
                                    @if let Some(detail) = &row.detail { p.review-meta { (detail) } }
                                    @if let Some((href, label)) = &row.link { (button_link(label, href, None)) }
                                }))
                            }
                        }
                    }
                }
            }
        }
    }
}

impl Activity {
    fn render(&self) -> Markup {
        html! {
            li data-entry=(format!("activity-{}", self.id)) {
                @let agent = self.harness.as_deref().map(crate::harness::Harness::from_client);
                div.comment-avatar {
                    @if let Some(agent) = &agent { (agent.icon()) }
                    @else if self.reviewer.is_some() { (super::components::reviewer_icon()) }
                    @else { span.wordmark-icon aria-hidden="true" { "SF" } }
                }
                div.command-room-message.command-room-activity-message {
                    div.command-room-event {
                        strong { (agent.as_ref().map(|a| a.name).or(self.reviewer.as_deref()).unwrap_or("Factory")) }
                        span.review-meta { "Activity" }
                        (super::timestamp(&self.at))
                    }
                    p { (&self.label) @if let Some(number) = self.number { " · v" (number) } }
                    @if let Some(href) = &self.href { a href=(href) { (&self.title) } }
                    @else { span { (&self.title) } }
                    @if let Some(model) = &self.model { p.review-meta { "Model · " (model) } }
                    @if !self.outcomes.is_empty() {
                        div.command-room-outcomes {
                            @for (status, count) in &self.outcomes {
                                @let state = match status.as_str() { "passed" => "approved", "failed" | "errored" => "blocked", _ => "waiting" };
                                (badge(format!("{count} {status}"), "outline", Some(state)))
                            }
                        }
                    }
                    p.review-meta { (&self.context) }
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Lane {
    Attention,
    Active,
    Waiting,
}

#[derive(PartialEq)]
struct Session {
    ticket: String,
    lane: Lane,
    status: &'static str,
    title: String,
    revision_title: Option<String>,
    context: String,
    detail: Option<String>,
    review: Option<ReviewSummary>,
    link: Option<(String, &'static str)>,
}

impl Session {
    fn status_pill(&self) -> Markup {
        let state = match self.status {
            "Implementation blocked" | "Code findings need attention" => "blocked",
            "Ready to publish" => "approved",
            _ if self.lane != Lane::Waiting => "pending",
            _ => "waiting",
        };
        status_pill(state, self.status)
    }

    fn priority(&self) -> u8 {
        match self.status {
            "Implementation blocked" => 0,
            _ => 1,
        }
    }

    fn action(&self) -> &'static str {
        match self.status {
            "Review plan" => "Review plan",
            "Review code" => "Review code",
            _ => self
                .link
                .as_ref()
                .map_or("Open workflow", |(_, label)| *label),
        }
    }

    fn reason(&self) -> &str {
        self.detail.as_deref().unwrap_or(match self.status {
            "Review plan" => "Implementation is waiting for a plan decision.",
            "Review code" => "The current revision is waiting for a review decision.",
            _ => "Review the failed or errored checks before continuing.",
        })
    }
}

#[derive(PartialEq)]
struct ReviewSummary {
    kind: &'static str,
    number: i64,
    submitted_at: String,
    outcomes: std::collections::BTreeMap<Status, usize>,
    checks: Vec<Check>,
    dismissed_groups: Vec<usize>,
    can_approve: bool,
    notes_required: bool,
}

impl ReviewSummary {
    fn new(
        kind: &'static str,
        number: i64,
        submitted_at: String,
        checks: &[Check],
        dismissed_groups: Vec<usize>,
        can_approve: bool,
        notes_required: bool,
    ) -> Self {
        let mut outcomes = std::collections::BTreeMap::new();
        for check in checks {
            *outcomes.entry(check.status).or_insert(0) += 1;
        }
        Self {
            kind,
            number,
            submitted_at,
            outcomes,
            checks: checks.to_vec(),
            dismissed_groups,
            can_approve,
            notes_required,
        }
    }

    fn render_metadata(&self) -> Markup {
        html! {
            dl.command-room-review-summary {
                div {
                    dt { "Submission" }
                    dd { (self.kind) " v" (self.number) " · " (super::timestamp(&self.submitted_at)) }
                }
                div {
                    dt { "Checks" }
                    dd.command-room-outcomes tabindex=[(!self.outcomes.is_empty()).then_some("0")] {
                        @if self.outcomes.is_empty() {
                            span.review-meta { "No checks recorded" }
                        }
                        @for (status, count) in &self.outcomes {
                            @let state = match status {
                                Status::Passed => "approved",
                                Status::Failed | Status::Errored => "blocked",
                                Status::Queued | Status::Running => "pending",
                                _ => "waiting",
                            };
                            (badge(format!("{count} {}", status.as_str()), "outline", Some(state)))
                        }
                    }
                }
            }
        }
    }

    fn render_results(&self, href: &str) -> Markup {
        let groups = crate::checks::finding_groups(&self.checks);
        let mut results = Vec::new();
        for group in &groups {
            let (priority, state, status) = if self.dismissed_groups.contains(&group.id) {
                (4, "waiting", "Dismissed")
            } else if group.actionable {
                (0, "blocked", "Needs action")
            } else {
                (2, "waiting", "Follow-up")
            };
            results.push((
                priority,
                group.root_cause.as_str(),
                state,
                status,
                Some(group.reports.len()),
            ));
        }
        let grouped_checks: std::collections::BTreeSet<_> = groups
            .iter()
            .flat_map(|group| &group.reports)
            .map(|report| report.source.check.as_str())
            .collect();
        for check in &self.checks {
            if check.kind == crate::checks::Kind::Agent
                && grouped_checks.contains(check.name.as_str())
            {
                continue;
            }
            let title = crate::agent_config::builtin_title(&check.name).unwrap_or(&check.name);
            let (priority, state) = match check.status {
                Status::Failed | Status::Errored => (0, "blocked"),
                Status::Running | Status::Queued => (1, "pending"),
                Status::Passed => (3, "approved"),
                Status::Skipped | Status::Duplicate => (4, "waiting"),
            };
            results.push((priority, title, state, check.status.as_str(), None));
        }
        results.sort_by_key(|row| row.0);
        html! {
            @if !results.is_empty() {
                section.command-room-results data-review-results=(href) aria-label="Review results" {
                    div.command-room-results-heading {
                        h4 { @if groups.is_empty() { "Check results" } @else { "Findings and checks" } }
                        @if results.len() > 4 {
                            div.command-room-pager hidden {
                                button.btn data-variant="outline" data-size="sm" type="button" data-result-step="-1" aria-label="Previous review results" { "←" }
                                span.review-meta data-result-range role="status" {}
                                button.btn data-variant="outline" data-size="sm" type="button" data-result-step="1" aria-label="Next review results" { "→" }
                            }
                        }
                    }
                    ul.command-room-checks aria-label="Review checks" {
                        @for (_, title, state, status, reports) in results {
                            li.command-room-check-row {
                                div {
                                    strong { (title) }
                                    @if let Some(count) = reports.filter(|count| *count > 1) {
                                        span.review-meta { (count) " reports" }
                                    }
                                }
                                (status_pill(state, status))
                            }
                        }
                    }
                }
            }
        }
    }
}

fn check_progress(checks: &[Check]) -> String {
    let running = checks
        .iter()
        .filter(|check| check.status == Status::Running)
        .count();
    let queued = checks
        .iter()
        .filter(|check| check.status == Status::Queued)
        .count();
    format!("{running} running · {queued} queued")
}

fn sessions(conn: &Connection) -> Result<Vec<Session>, Error> {
    let mut query = conn.prepare("SELECT t.id, t.repo, v.id, v.ticket_title, v.ticket_key,
        r.id, w.policy, COALESCE(i.blocker, w.blocker)
        FROM tickets t
        LEFT JOIN versions v ON v.id = (SELECT id FROM versions WHERE ticket_id = t.id ORDER BY number DESC LIMIT 1)
        LEFT JOIN changes c ON c.ticket_id = t.id
        LEFT JOIN revisions r ON r.id = (SELECT id FROM revisions WHERE change_id = c.id ORDER BY number DESC LIMIT 1)
        LEFT JOIN workflow_runs w ON w.ticket_id = t.id
        LEFT JOIN implementation_runs i ON i.plan_version_id = v.id
        WHERE v.cancelled_at IS NULL
          AND (v.id IS NOT NULL OR r.id IS NOT NULL OR w.ticket_id IS NOT NULL)
          AND NOT (r.id IS NOT NULL AND r.plan_version_id IS v.id AND r.state = 'approved'
                   AND (r.published_pr_url IS NOT NULL OR r.adoption_json IS NOT NULL))
        ORDER BY MAX(COALESCE(v.submitted_at, ''), COALESCE(r.submitted_at, ''),
                     COALESCE(v.decided_at, ''), COALESCE(r.decided_at, '')) DESC, t.id")?;
    let candidates = query.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<i64>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<i64>>(5)?,
            if matches!(row.get_ref(6)?, rusqlite::types::ValueRef::Null) {
                Policy::default()
            } else {
                crate::checks::decode(row, 6)?
            },
            row.get::<_, Option<String>>(7)?,
        ))
    })?;
    let mut sessions = Vec::new();
    for candidate in candidates {
        let (ticket, repo, plan, title, key, revision, policy, blocker) = candidate?;
        let key = key.unwrap_or_else(|| ticket.clone());
        let mut row = Session {
            ticket,
            lane: Lane::Waiting,
            status: if policy.has(Stage::Plan) {
                "Awaiting plan"
            } else {
                "Awaiting revision"
            },
            revision_title: None,
            title: title.clone().unwrap_or_else(|| key.clone()),
            context: format!("{} · {key}", crate::git::repository(&repo).name),
            detail: blocker,
            review: None,
            link: None,
        };
        if let Some(id) = revision {
            let review = revisions::get(conn, id)?;
            let entry = review.history.first().ok_or(Error::NotFound)?;
            if entry.plan_version_id == plan && review.reviewable() {
                row.revision_title = entry
                    .title
                    .clone()
                    .or_else(|| review.adoption.as_ref().map(|source| source.title.clone()));
                row.title = title
                    .or_else(|| review.adoption.as_ref().map(|source| source.title.clone()))
                    .or_else(|| row.revision_title.clone())
                    .unwrap_or(row.title);
                row.link = Some((format!("/revisions/{id}"), "Open code review"));
                row.detail = None;
                (row.lane, row.status) = match entry.state.as_str() {
                    "approved" => (Lane::Attention, "Ready to publish"),
                    "changes_requested" if review.adoption.is_none() => {
                        (Lane::Waiting, "Awaiting revised code")
                    }
                    "changes_requested" => continue,
                    _ if workflow::checking(&review.checks) => {
                        row.detail = Some(check_progress(&review.checks));
                        (Lane::Active, "Code checks")
                    }
                    _ if review.fixing => (Lane::Active, "Agent revising"),
                    _ if review.can_decide(id) => (Lane::Attention, "Review code"),
                    _ if review
                        .checks
                        .iter()
                        .any(|c| matches!(c.status, Status::Failed | Status::Errored)) =>
                    {
                        (Lane::Attention, "Code findings need attention")
                    }
                    _ => continue,
                };
                if row.lane == Lane::Attention {
                    row.review = Some(ReviewSummary::new(
                        "Revision",
                        entry.number,
                        entry.submitted_at.clone(),
                        &review.checks,
                        review
                            .finding_budgets
                            .iter()
                            .filter(|row| row.dismissed)
                            .map(|row| row.group_id)
                            .collect(),
                        true,
                        review.adoption.is_none(),
                    ));
                }
                sessions.push(row);
                continue;
            }
        }
        if let Some(id) = plan {
            let plan = store::get(conn, id)?;
            row.link = Some((format!("/reviews/{id}"), "Open plan"));
            (row.lane, row.status) =
                if plan.decision == Decision::Pending && workflow::checking(&plan.checks) {
                    row.detail = Some(check_progress(&plan.checks));
                    (Lane::Active, "Plan checks")
                } else if plan.decision == Decision::Pending && policy.has(Stage::ApprovePlan) {
                    (Lane::Attention, "Review plan")
                } else if let Decision::ChangesRequested { .. } = plan.decision {
                    (Lane::Waiting, "Awaiting revised plan")
                } else {
                    (Lane::Waiting, "Awaiting revision")
                };
            if row.lane == Lane::Attention || (row.lane == Lane::Waiting && row.detail.is_some()) {
                row.review = Some(ReviewSummary::new(
                    "Plan",
                    plan.number,
                    plan.submitted_at,
                    &plan.checks,
                    plan.dismissed_groups.into_iter().collect(),
                    plan.workspace.commit.is_some(),
                    true,
                ));
            }
        }
        if row.lane == Lane::Waiting && row.detail.is_some() {
            (row.lane, row.status) = (Lane::Attention, "Implementation blocked");
        }
        sessions.push(row);
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_results_use_root_cause_titles_and_keep_standalone_checks() -> serde_json::Result<()> {
        let checks: Vec<Check> = serde_json::from_value(serde_json::json!([
            {"name":"Passed standalone", "status":"passed"},
            {"name":"Raw agent check", "kind":"agent", "status":"failed", "findings":[
                {"severity":"high", "title":"Individual report", "root_cause":"Shared root cause", "evidence":"Do not show this on Stage."}
            ]},
            {"name":"Consolidated duplicate", "kind":"agent", "status":"duplicate", "findings":[
                {"severity":"high", "title":"Second report", "evidence":"Another report body", "disposition":"duplicate",
                 "duplicate_of":{"title":"Individual report", "source":{"check":"Raw agent check", "index":0}}}
            ]},
            {"name":"Timed out", "kind":"agent", "status":"errored"},
            {"name":"Build", "status":"passed"},
            {"name":"Lint", "status":"passed"}
        ]))?;
        let review = ReviewSummary::new("Plan", 1, String::new(), &checks, vec![], true, true);
        let markup = review.render_results("/reviews/1").into_string();
        assert_eq!(markup.matches("Shared root cause").count(), 1);
        assert!(markup.contains("2 reports") && markup.contains("Needs action"));
        assert!(markup.contains("Timed out") && markup.contains("Previous review results"));
        assert!(
            markup.find("Shared root cause").unwrap() < markup.find("Passed standalone").unwrap()
        );
        for hidden in [
            "Raw agent check",
            "Consolidated duplicate",
            "Individual report",
            "Do not show this",
        ] {
            assert!(!markup.contains(hidden));
        }
        Ok(())
    }

    #[test]
    fn spotlight_prioritizes_blockers_then_oldest_reviews() {
        let sessions = [
            (Lane::Attention, "Review plan", "Newer approval"),
            (Lane::Active, "Code checks", "Still running"),
            (Lane::Attention, "Ready to publish", "Reviewed code"),
            (Lane::Attention, "Review code", "Older approval"),
            (Lane::Attention, "Implementation blocked", "Unblock this"),
        ]
        .into_iter()
        .map(|(lane, status, title)| Session {
            ticket: title.into(),
            lane,
            status,
            title: title.into(),
            revision_title: None,
            context: String::new(),
            detail: None,
            review: None,
            link: None,
        })
        .collect();
        let board = Board { sessions }.render_stage(false).into_string();
        let positions = ["Unblock this", "Older approval", "Newer approval"]
            .map(|title| board.find(&format!("data-spotlight=\"{title}\"")).unwrap());
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(board.matches("data-pick=").count(), 3);
        assert!(!board.contains("Still running"));
        assert!(!board.contains("Reviewed code"));
    }
}
