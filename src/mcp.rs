use std::{sync::Arc, time::Duration};

use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{
        router::tool::ToolRouter,
        wrapper::{Json, Parameters},
    },
    model::{ErrorData, ServerCapabilities, ServerConfig},
    service::{RequestContext, RoleServer},
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    agent_config::Config,
    attachments::MAX_REQUEST_BYTES,
    follow_ups,
    git::RequesterWorktree,
    implementation, revisions,
    store::{self, Attribution, ClientIdentity, Error, Store, Submission, Version},
};

#[derive(Clone)]
struct Server {
    store: Store,
    base_url: String,
    tool_router: ToolRouter<Self>,
    requester_worktree: RequesterWorktree,
    config: Option<Arc<Config>>,
    workflow: Arc<crate::workflow::Config>,
}

#[derive(Deserialize, JsonSchema)]
struct Ticket {
    /// Stable Kaneo ticket ID.
    ticket_id: String,
}

#[derive(Serialize, JsonSchema)]
struct FollowUps {
    follow_ups: Vec<follow_ups::FollowUp>,
}

#[derive(Deserialize, JsonSchema)]
struct PublicationReports {
    /// Pass the last report ID from the previous page to fetch older reports.
    before: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
struct PlanLookup {
    /// Stable Kaneo ticket ID. Omit only when looking up a pending plan by worktree.
    ticket_id: Option<String>,
    /// Canonical Git worktree root. Use only if the ticket ID is not known.
    worktree_root: Option<String>,
    /// Enable when the user explicitly asks to start or resume implementation, not to inspect status.
    #[serde(default)]
    resume_implementation: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ReviewWait {
    /// Stable Kaneo ticket ID.
    ticket_id: String,
    /// Exact current version ID to wait for (not its display number).
    version: i64,
    /// Last check_cursor from the exact version's status or wait response. Pass it to wake on check changes.
    check_cursor: Option<String>,
    /// Enable only for a full plan workflow authorized to implement after approval, not a status-only wait.
    #[serde(default)]
    continue_after_approval: bool,
}

#[derive(JsonSchema, Serialize)]
struct ReviewWaitResult {
    #[serde(flatten)]
    update: store::ReviewUpdate,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<&'static str>,
}

#[derive(JsonSchema, Serialize)]
struct PlanStatus {
    #[serde(flatten)]
    plan: Version,
    stage: &'static str,
    implementation_ready: bool,
    can_auto_revise: bool,
    review_url: String,
    check_cursor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<&'static str>,
}

impl PlanStatus {
    fn new(base_url: &str, mut plan: Version) -> Self {
        let implementation_ready = plan.workflow.plan_ready(&plan);
        let current = plan.current_version == plan.version;
        let stage = if !current {
            "superseded"
        } else if matches!(plan.decision, store::Decision::Cancelled { .. }) {
            "cancelled"
        } else if implementation_ready {
            "implement"
        } else if crate::workflow::checking(&plan.checks) {
            "agent_review"
        } else if plan.decision == store::Decision::Pending {
            "approve_plan"
        } else {
            "plan"
        };
        let check_cursor = plan.check_cursor();
        plan.checks = plan.actionable_checks();
        Self {
            stage,
            implementation_ready,
            can_auto_revise: current
                && plan.decision == store::Decision::Pending
                && plan
                    .workflow
                    .can_auto_revise(plan.automatic_revisions_used, &plan.checks),
            review_url: format!("{base_url}/reviews/{}", plan.version),
            check_cursor,
            plan,
            next: None,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
struct RevisionWait {
    /// Stable Kaneo ticket ID.
    ticket_id: String,
    /// Exact current revision ID, not its display number.
    revision_id: i64,
    /// Last check_cursor from the exact code revision's status. Wakes the wait on check changes.
    check_cursor: Option<String>,
}

#[derive(JsonSchema, Serialize)]
struct RevisionStatus {
    #[serde(flatten)]
    revision: revisions::Status,
    review_url: String,
    /// Download the PNG for this exact revision once it is ready to publish.
    traceability_image_url: String,
    check_cursor: String,
}

#[derive(JsonSchema, Serialize)]
struct LatestRevision {
    revision: Option<RevisionStatus>,
}

#[derive(Deserialize, JsonSchema)]
struct CommentInput {
    /// Exact database revision ID, not its display number.
    revision_id: i64,
    /// General Markdown comment, up to 4,096 bytes.
    body: String,
    harness: Option<ClientIdentity>,
}
#[derive(Deserialize, JsonSchema)]
struct CommentThread {
    revision_id: i64,
}

#[derive(Deserialize, JsonSchema)]
struct PlanCommentInput {
    /// Exact database plan version ID, not its display number.
    version: i64,
    /// General Markdown comment, up to 4,096 bytes.
    body: String,
    harness: Option<ClientIdentity>,
}

#[derive(Deserialize, JsonSchema)]
struct PlanCommentThread {
    version: i64,
}

#[derive(Serialize, JsonSchema)]
struct PostedComment {
    comment_id: i64,
}
#[derive(Serialize, JsonSchema)]
struct Comments {
    comments: Vec<crate::comments::Comment>,
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Start the saved Factory workflow for authorized work. Follow its configured stages and recorded Git worktree. Submit an exact committed revision before publication. A workflow without human approval does not grant permission to publish. Use record_follow_up to link a separately created Kaneo ticket for deferred work at any stage. For an unrelated existing GitHub PR, use adopt_pull_request. After publishing an approved revision, follow the watch-ci skill on its PR. Small in-scope CI/CD repairs can be pushed directly to that PR; submit substantial repairs immediately as a new revision before pushing.")
    }
}

#[tool_router]
impl Server {
    #[tool(
        description = "Start or read the saved local workflow for a ticket and exact Git worktree. Only call to start authorized work, not for read-only ticket status. Returns the frozen stage list and starting Git base. Does not publish changes or record approval."
    )]
    async fn start_workflow(
        &self,
        Parameters(input): Parameters<crate::workflow::Start>,
    ) -> Result<Json<crate::workflow::Run>, ErrorData> {
        let workflow = self.workflow.clone();
        let worktree = self.requester_worktree;
        self.store
            .run(move |conn| crate::workflow::start(conn, input, worktree, &workflow))
            .await
            .map(Json)
            .map_err(tool_error)
    }

    #[tool(
        description = "Link a separately created Kaneo ticket to an existing Factory work item at any workflow stage. Records what will not be fixed in this stage and why. Does not create the Kaneo ticket, change checks, record approval, or change the workflow stage. Retry with the same details to avoid duplicates."
    )]
    async fn record_follow_up(
        &self,
        Parameters(input): Parameters<follow_ups::Record>,
    ) -> Result<Json<follow_ups::FollowUp>, ErrorData> {
        self.store
            .run(move |conn| follow_ups::record(conn, input))
            .await
            .map(Json)
            .map_err(tool_error)
    }

    #[tool(
        description = "List the deferred work linked to a Factory ticket, even before a plan or code revision exists."
    )]
    async fn list_follow_ups(
        &self,
        Parameters(input): Parameters<Ticket>,
    ) -> Result<Json<FollowUps>, ErrorData> {
        self.store
            .run(move |conn| {
                follow_ups::require_ticket(conn, &input.ticket_id)?;
                Ok(FollowUps {
                    follow_ups: follow_ups::list(conn, &input.ticket_id)?,
                })
            })
            .await
            .map(Json)
            .map_err(tool_error)
    }

    #[tool(
        description = "Save an immutable plan version for a Kaneo ticket. A pending plan can be revised before a human decision by supplying its exact version as expected_version. After submitting, post the review URL and watch the returned version and check_cursor with factory_watch_review in Pi, or wait_for_review in other clients."
    )]
    async fn submit_plan(
        &self,
        Parameters(input): Parameters<Submission>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<PlanStatus>, ErrorData> {
        let (harness, mcp_client) = submission_identities(input.harness.as_ref(), &context)?;
        let requester_worktree = self.requester_worktree;
        let workflow = self.workflow.clone();
        let config = self.config.clone();
        let base_url = self.base_url.clone();
        let status = self
            .store
            .run(move |conn| {
                let requester = requester_worktree.identity(&input.workspace.root)?;
                let plan = store::submit(
                    conn,
                    input,
                    Attribution {
                        requester,
                        agent_name: harness.name,
                        agent_version: harness.version,
                        mcp_client,
                    },
                    config.as_deref(),
                    &workflow,
                )?;
                Ok(PlanStatus::new(&base_url, plan))
            })
            .await
            .map_err(tool_error)?;
        Ok(Json(status))
    }

    #[tool(
        description = "Fetch the current plan for a ticket, or find the unique pending plan by canonical Git worktree root. Returns the plan, browser decision, checks, and check_cursor for waiting on updates. Set resume_implementation=true when asked to pick up authorized implementation, not for a read-only status check."
    )]
    async fn get_plan_status(
        &self,
        Parameters(input): Parameters<PlanLookup>,
    ) -> Result<Json<PlanStatus>, ErrorData> {
        let base_url = self.base_url.clone();
        let status = self
            .store
            .run(move |conn| {
                let tx = conn.transaction_with_behavior(if input.resume_implementation {
                    rusqlite::TransactionBehavior::Immediate
                } else {
                    rusqlite::TransactionBehavior::Deferred
                })?;
                let plan = match (input.ticket_id, input.worktree_root) {
                    (Some(ticket), None) => store::latest(&tx, &ticket)?,
                    (None, Some(root)) => store::pending_in_worktree(&tx, &root)?,
                    _ => return Err(Error::Invalid("Supply either ticket_id or worktree_root.")),
                };
                let approved = plan.workflow.plan_ready(&plan);
                let mut status = PlanStatus::new(&base_url, plan);
                if approved && let Some(id) = revisions::latest_id(&tx, &status.plan.ticket_id)? {
                    let revision = revisions::status(&tx, id)?;
                    if revision.review_current && revision.plan_version_id == Some(status.plan.version) {
                        status.stage = revision.stage;
                    }
                }
                if input.resume_implementation && approved {
                    implementation::start(&tx, &status.plan)?;
                    status.next = Some("Resume the full implementation plan. Preserve existing work, complete the remaining acceptance criteria, verify, then commit and submit the revision for Software Factory review. If the current plan already has a code revision, resume its review instead. A partial checkpoint is not a completion condition.");
                }
                tx.commit()?;
                Ok(status)
            })
            .await
            .map_err(tool_error)?;
        Ok(Json(status))
    }

    #[tool(
        description = "Wait up to 20 seconds for a browser decision or check change on the exact current plan version. Pass check_cursor from the latest status or checks_changed response. On decided, fetch get_plan_status. Set continue_after_approval only when the user requested implementation after approval; this returns a handoff reminder. Errors if superseded."
    )]
    async fn wait_for_review(
        &self,
        Parameters(input): Parameters<ReviewWait>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<ReviewWaitResult>, ErrorData> {
        let update = tokio::select! {
            biased;
            _ = context.ct.cancelled() => return Err(ErrorData::internal_error("Review wait interrupted", None)),
            result = self.store.wait_for_review(input.ticket_id, input.version, input.check_cursor, Duration::from_secs(20)) => result.map_err(tool_error)?,
        };
        let next = (input.continue_after_approval && matches!(update, store::ReviewUpdate::Decided))
            .then_some("Fetch the exact plan status. If it is approved and still current, follow the factory-submit skill to start or resume implementation after verifying the worktree. Do not stop at an approval recap.");
        Ok(Json(ReviewWaitResult { update, next }))
    }

    #[tool(
        description = "Report an implementation turn ending, a concrete scope or permission blocker, or an explicitly authorized resume. Factory returns whether to continue, pause, or review the submitted revision. A routine test or build failure is not a blocker."
    )]
    async fn report_implementation(
        &self,
        Parameters(report): Parameters<implementation::Report>,
    ) -> Result<Json<implementation::Action>, ErrorData> {
        let action = self
            .store
            .run(move |conn| implementation::report(conn, report))
            .await
            .map_err(tool_error)?;
        Ok(Json(action))
    }

    #[tool(
        description = "Record a committed Git snapshot for the saved workflow. Supply the current plan version if the workflow includes a plan; otherwise omit it. The saved stages control checks and human approval. When submitting as an agent, always pass a title describing the changes in this round rather than reusing the plan title or an unchanged commit subject. Retains the snapshot locally and returns a review URL and check_cursor. After submission, watch with factory_watch_review in Pi, or wait_for_revision_review in other clients. Does not push or open a PR."
    )]
    async fn submit_revision(
        &self,
        Parameters(input): Parameters<revisions::Submission>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<RevisionStatus>, ErrorData> {
        let (harness, peer) = submission_identities(input.harness.as_ref(), &context)?;
        let worktree = self.requester_worktree;
        let config = self.config.clone();
        let revision = self
            .store
            .run(move |conn| {
                revisions::submit(conn, input, worktree, harness, peer, config.as_deref())
            })
            .await
            .map_err(tool_error)?;
        Ok(Json(self.revision_status(revision)))
    }

    #[tool(
        description = "Append a general Markdown comment to an exact code revision. Does not submit evidence to checks, start a check, or change the decision. Returns the comment ID."
    )]
    async fn add_revision_comment(
        &self,
        Parameters(input): Parameters<CommentInput>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<PostedComment>, ErrorData> {
        let (author, _) = submission_identities(input.harness.as_ref(), &context)?;
        self.store
            .run(move |conn| {
                crate::comments::add(
                    conn,
                    crate::store::RunOwner::Revision(input.revision_id),
                    &author.name,
                    &input.body,
                )
            })
            .await
            .map(|comment_id| Json(PostedComment { comment_id }))
            .map_err(tool_error)
    }

    #[tool(
        description = "Read general agent comments on an exact code revision in posting order. Submission verification is separate."
    )]
    async fn list_revision_comments(
        &self,
        Parameters(input): Parameters<CommentThread>,
    ) -> Result<Json<Comments>, ErrorData> {
        self.store
            .run(move |conn| {
                crate::comments::list(conn, crate::store::RunOwner::Revision(input.revision_id))
            })
            .await
            .map(|comments| Json(Comments { comments }))
            .map_err(tool_error)
    }

    #[tool(
        description = "Append a general Markdown comment to an exact plan version. Does not start a check or change the decision. Returns the comment ID."
    )]
    async fn add_plan_comment(
        &self,
        Parameters(input): Parameters<PlanCommentInput>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<PostedComment>, ErrorData> {
        let (author, _) = submission_identities(input.harness.as_ref(), &context)?;
        self.store
            .run(move |conn| {
                crate::comments::add(
                    conn,
                    crate::store::RunOwner::Plan(input.version),
                    &author.name,
                    &input.body,
                )
            })
            .await
            .map(|comment_id| Json(PostedComment { comment_id }))
            .map_err(tool_error)
    }

    #[tool(description = "Read general agent comments on an exact plan version in posting order.")]
    async fn list_plan_comments(
        &self,
        Parameters(input): Parameters<PlanCommentThread>,
    ) -> Result<Json<Comments>, ErrorData> {
        self.store
            .run(move |conn| {
                crate::comments::list(conn, crate::store::RunOwner::Plan(input.version))
            })
            .await
            .map(|comments| Json(Comments { comments }))
            .map_err(tool_error)
    }

    #[tool(
        description = "Adopt an existing GitHub PR into Factory code review without creating a plan. Read the ticket, PR description, review discussion and exact diff first; submit a source-linked Markdown summary of changes, ticket alignment and open questions. Fetch the PR head and target locally before submitting. Use again with expected_revision for a refreshed snapshot. Does not write to GitHub."
    )]
    async fn adopt_pull_request(
        &self,
        Parameters(input): Parameters<crate::adoption::Submission>,
    ) -> Result<Json<RevisionStatus>, ErrorData> {
        let worktree = self.requester_worktree;
        let config = self.config.clone();
        let revision = self
            .store
            .run(move |conn| crate::adoption::submit(conn, input, worktree, config.as_deref()))
            .await
            .map_err(tool_error)?;
        Ok(Json(self.revision_status(revision)))
    }

    #[tool(
        description = "Record an existing GitHub PR for the exact current approved Factory revision. First verify the PR URL and head SHA on GitHub (use the PR head even when merged). Makes the approved workflow appear under Completed and queues a non-blocking retrospective without changing review results. Does not create, edit, or merge the PR. Continue with the watch-ci skill; recording publication is not CI completion."
    )]
    async fn record_publication(
        &self,
        Parameters(input): Parameters<revisions::Publication>,
    ) -> Result<Json<String>, ErrorData> {
        let config = self.config.clone();
        self.store
            .run(move |conn| {
                revisions::record_publication(
                    conn,
                    input,
                    config.as_ref().map(|config| &config.publication_report),
                )
            })
            .await
            .map(Json)
            .map_err(tool_error)
    }

    #[tool(
        description = "Read up to 25 post-publication workflow reports, newest first. Compare aggregate plan and code iteration, elapsed time, and recorded human decisions across runs before tuning agents. Read-only."
    )]
    async fn list_publication_reports(
        &self,
        Parameters(input): Parameters<PublicationReports>,
    ) -> Result<Json<Vec<crate::publication_reports::Report>>, ErrorData> {
        self.store
            .run(move |conn| crate::publication_reports::list(conn, input.before))
            .await
            .map(Json)
            .map_err(tool_error)
    }

    #[tool(
        description = "Read the latest code revision for a ticket. Stage automatic_rework means the current revision is eligible for per-finding rework; final approval is separate. Null revision means none was submitted."
    )]
    async fn get_revision_status(
        &self,
        Parameters(ticket): Parameters<Ticket>,
    ) -> Result<Json<LatestRevision>, ErrorData> {
        let revision = self
            .store
            .run(move |conn| revisions::latest_status(conn, &ticket.ticket_id))
            .await
            .map_err(tool_error)?;
        Ok(Json(LatestRevision {
            revision: revision.map(|value| self.revision_status(value)),
        }))
    }

    #[tool(
        description = "Wait up to 20 seconds for a browser decision, check change, or completion without human approval on the exact current revision. Pass the last check_cursor to wake on check changes. Errors if the revision or its plan is superseded or cancelled."
    )]
    async fn wait_for_revision_review(
        &self,
        Parameters(input): Parameters<RevisionWait>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<RevisionStatus>, ErrorData> {
        let revision = tokio::select! {
            biased;
            _ = context.ct.cancelled() => return Err(ErrorData::internal_error("Revision review wait interrupted", None)),
            result = revisions::wait(&self.store, input.ticket_id, input.revision_id, input.check_cursor, Duration::from_secs(20)) => result.map_err(tool_error)?,
        };
        Ok(Json(self.revision_status(revision)))
    }

    fn revision_status(&self, revision: revisions::Status) -> RevisionStatus {
        RevisionStatus {
            review_url: format!("{}/revisions/{}", self.base_url, revision.revision_id),
            traceability_image_url: format!(
                "{}/revisions/{}/traceability.png",
                self.base_url, revision.revision_id
            ),
            check_cursor: crate::checks::cursor(&revision.checks),
            revision,
        }
    }
}

fn submission_identities(
    declared: Option<&ClientIdentity>,
    context: &RequestContext<RoleServer>,
) -> Result<(ClientIdentity, ClientIdentity), ErrorData> {
    let peer = context
        .peer
        .peer_info()
        .ok_or_else(|| ErrorData::internal_error("Missing MCP client identity", None))?;
    let mcp_client = ClientIdentity {
        name: peer.client_info.name.clone(),
        version: peer.client_info.version.clone(),
    };
    let harness = crate::harness::resolve(declared, &mcp_client).map_err(tool_error)?;
    Ok((
        ClientIdentity {
            name: harness.name.clone(),
            version: harness.version.clone(),
        },
        mcp_client,
    ))
}

fn tool_error(error: Error) -> ErrorData {
    match error {
        Error::Invalid(_) | Error::Conflict(_) | Error::NotFound => {
            ErrorData::invalid_params(error.to_string(), None)
        }
        Error::Database(_) | Error::Task(_) => {
            eprintln!("{error}");
            ErrorData::internal_error("Could not read or write the plan store", None)
        }
    }
}

pub async fn serve_stdio(
    store: Store,
    base_url: String,
    config: Option<Config>,
    workflow: crate::workflow::Config,
) -> anyhow::Result<()> {
    let server = Server {
        store,
        base_url,
        tool_router: Server::tool_router(),
        requester_worktree: RequesterWorktree::LaunchDirectory,
        config: config.map(Arc::new),
        workflow: Arc::new(workflow),
    };
    let (read, write) = rmcp::transport::stdio();
    let transport = rmcp::transport::async_rw::AsyncRwTransport::new_server(read, write)
        .with_max_line_length(MAX_REQUEST_BYTES);
    server.serve(transport).await?.waiting().await?;
    Ok(())
}

#[cfg(test)]
pub fn http_router(store: Store, base_url: String) -> axum::Router {
    http_router_with_config(store, base_url, None, Default::default())
}

pub fn http_router_with_config(
    store: Store,
    base_url: String,
    config: Option<Config>,
    workflow: crate::workflow::Config,
) -> axum::Router {
    let config = config.map(Arc::new);
    let workflow = Arc::new(workflow);
    let lifecycle_store = store.clone();
    let service = StreamableHttpService::new(
        move || {
            Ok(Server {
                store: store.clone(),
                base_url: base_url.clone(),
                tool_router: Server::tool_router(),
                requester_worktree: RequesterWorktree::SubmittedRoot,
                config: config.clone(),
                workflow: workflow.clone(),
            })
        },
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .with_max_request_body_bytes(MAX_REQUEST_BYTES)
            .enforce_origin_validation()
            .with_json_response(true),
    );
    axum::Router::new()
        .route_service("/mcp", service)
        .route(
            "/implementation",
            axum::routing::post(report_implementation_http),
        )
        .route("/review-wait", axum::routing::post(wait_http))
        .with_state(lifecycle_store)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum WatchWait {
    Plan(ReviewWait),
    Revision {
        #[serde(flatten)]
        input: RevisionWait,
        activity: Option<revisions::Activity>,
        #[serde(default)]
        wake_on_findings: bool,
    },
}

async fn wait_http(
    axum::extract::State(store): axum::extract::State<Store>,
    headers: axum::http::HeaderMap,
    axum::Json(input): axum::Json<WatchWait>,
) -> Result<axum::Json<store::ReviewUpdate>, (axum::http::StatusCode, &'static str)> {
    use axum::http::StatusCode;
    use store::ReviewUpdate;
    if !local_harness(&headers) {
        return Err((
            StatusCode::FORBIDDEN,
            "Only local harnesses can watch reviews.",
        ));
    }
    let wait = Duration::from_secs(20);
    let update = match input {
        WatchWait::Plan(input) => {
            store
                .wait_for_review(input.ticket_id, input.version, input.check_cursor, wait)
                .await
        }
        WatchWait::Revision {
            input,
            activity,
            wake_on_findings,
        } => {
            async {
                if let Some(activity) = activity {
                    let ticket = input.ticket_id.clone();
                    let id = input.revision_id;
                    store
                        .run(move |conn| revisions::record_activity(conn, &ticket, id, activity))
                        .await?;
                }
                let observed = input.check_cursor.clone();
                revisions::wait(
                    &store,
                    input.ticket_id,
                    input.revision_id,
                    input.check_cursor,
                    wait,
                )
                .await
                .map(|revision| {
                    if revision.stage == "complete"
                        || (revision.stage == "attention" && !wake_on_findings)
                    {
                        return ReviewUpdate::WorkflowFinished {
                            stage: revision.stage,
                        };
                    }
                    if revision.decision != store::Decision::Pending {
                        return ReviewUpdate::Decided;
                    }
                    let check_cursor = crate::checks::cursor(&revision.checks);
                    if observed.as_ref() == Some(&check_cursor) {
                        ReviewUpdate::Pending
                    } else {
                        ReviewUpdate::ChecksChanged {
                            check_cursor,
                            checks: revision.checks,
                        }
                    }
                })
            }
            .await
        }
    };
    match update {
        Ok(update) => Ok(axum::Json(update)),
        Err(Error::Conflict(message)) => Err((StatusCode::CONFLICT, message)),
        Err(Error::NotFound) => Err((StatusCode::NOT_FOUND, "Review not found.")),
        Err(error) => {
            eprintln!("Could not watch review: {error}");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "Could not watch review."))
        }
    }
}

fn local_harness(headers: &axum::http::HeaderMap) -> bool {
    use axum::http::{header, uri::Authority};
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(|host| host.parse::<Authority>().ok());
    !headers.contains_key(header::ORIGIN)
        && host.is_some_and(|host| matches!(host.host(), "127.0.0.1" | "localhost"))
}

async fn report_implementation_http(
    axum::extract::State(store): axum::extract::State<Store>,
    headers: axum::http::HeaderMap,
    axum::Json(report): axum::Json<implementation::Report>,
) -> Result<axum::Json<implementation::Action>, (axum::http::StatusCode, &'static str)> {
    use axum::http::StatusCode;
    if !local_harness(&headers) {
        return Err((
            StatusCode::FORBIDDEN,
            "Only local harnesses can report implementation progress.",
        ));
    }
    match store
        .run(move |conn| implementation::report(conn, report))
        .await
    {
        Ok(action) => Ok(axum::Json(action)),
        Err(Error::Conflict(message)) => Err((StatusCode::CONFLICT, message)),
        Err(Error::Invalid(message)) => Err((StatusCode::BAD_REQUEST, message)),
        Err(Error::NotFound) => Err((StatusCode::NOT_FOUND, "Plan not found.")),
        Err(error) => {
            eprintln!("Could not record implementation progress: {error}");
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not record implementation progress.",
            ))
        }
    }
}
