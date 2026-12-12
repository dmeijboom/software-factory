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
    git::RequesterWorktree,
    revisions,
    store::{self, Attribution, ClientIdentity, Error, Store, Submission, Version},
};

#[derive(Clone)]
struct Server {
    store: Store,
    base_url: String,
    tool_router: ToolRouter<Self>,
    requester_worktree: RequesterWorktree,
    config: Option<Arc<Config>>,
}

#[derive(Deserialize, JsonSchema)]
struct Ticket {
    /// Stable Kaneo ticket ID.
    ticket_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct ReviewWait {
    /// Stable Kaneo ticket ID.
    ticket_id: String,
    /// Exact current version ID to wait for (not its display number).
    version: i64,
}

#[derive(JsonSchema, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum ReviewWaitStatus {
    Pending,
    Decided,
}

#[derive(JsonSchema, Serialize)]
struct PlanStatus {
    #[serde(flatten)]
    plan: Version,
    review_url: String,
}

#[derive(Deserialize, JsonSchema)]
struct RevisionWait {
    /// Stable Kaneo ticket ID.
    ticket_id: String,
    /// Exact current revision ID, not its display number.
    revision_id: i64,
}

#[derive(JsonSchema, Serialize)]
struct RevisionStatus {
    #[serde(flatten)]
    revision: revisions::Status,
    review_url: String,
}

#[derive(JsonSchema, Serialize)]
struct LatestRevision {
    revision: Option<RevisionStatus>,
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Submit plans and Git revisions for human review. Check the current approved plan and its Git worktree before implementing. Submit the committed implementation for local review before pushing or opening a PR.")
    }
}

#[tool_router]
impl Server {
    #[tool(
        description = "Save an immutable plan version for a Kaneo ticket. The new version needs browser review. Returns the version and its review URL."
    )]
    async fn submit_plan(
        &self,
        Parameters(input): Parameters<Submission>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<PlanStatus>, ErrorData> {
        let (harness, mcp_client) = submission_identities(input.harness.as_ref(), &context)?;
        let requester_worktree = self.requester_worktree;
        let plan = self
            .store
            .run(move |conn| {
                let requester = requester_worktree.identity(&input.workspace.root)?;
                store::submit(
                    conn,
                    input,
                    Attribution {
                        requester,
                        agent_name: harness.name,
                        agent_version: harness.version,
                        mcp_client,
                    },
                )
            })
            .await
            .map_err(tool_error)?;
        Ok(Json(self.status(plan)))
    }

    #[tool(
        description = "Fetch the current plan version for a Kaneo ticket, with its saved contents, Git worktree, and reviewer decision or feedback."
    )]
    async fn get_plan_status(
        &self,
        Parameters(input): Parameters<Ticket>,
    ) -> Result<Json<PlanStatus>, ErrorData> {
        let plan = self
            .store
            .run(move |conn| store::latest(conn, &input.ticket_id))
            .await
            .map_err(tool_error)?;
        Ok(Json(self.status(plan)))
    }

    #[tool(
        description = "Wait up to 20 seconds for a browser decision on the exact current plan version. Repeat on pending; on decided, fetch get_plan_status for the decision. Errors if a newer version superseded this one."
    )]
    async fn wait_for_review(
        &self,
        Parameters(input): Parameters<ReviewWait>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<ReviewWaitStatus>, ErrorData> {
        let decided = tokio::select! {
            biased;
            _ = context.ct.cancelled() => return Err(ErrorData::internal_error("Review wait interrupted", None)),
            result = self.store.wait_for_review(input.ticket_id, input.version, Duration::from_secs(20)) => result.map_err(tool_error)?,
        };
        Ok(Json(if decided {
            ReviewWaitStatus::Decided
        } else {
            ReviewWaitStatus::Pending
        }))
    }

    #[tool(
        description = "Record a committed Git snapshot of the current approved plan for local human review. Retains the snapshot locally and returns a review URL. Does not push or open a PR."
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
        description = "Read the latest code revision for a ticket, including its decision, reviewed head and target, and whether its plan is still current and approved. Null revision means none was submitted."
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
        description = "Wait up to 20 seconds for a browser decision on the exact current revision. Repeat on pending. Errors if its revision or approved plan is superseded or cancelled."
    )]
    async fn wait_for_revision_review(
        &self,
        Parameters(input): Parameters<RevisionWait>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<RevisionStatus>, ErrorData> {
        let revision = tokio::select! {
            biased;
            _ = context.ct.cancelled() => return Err(ErrorData::internal_error("Revision review wait interrupted", None)),
            result = revisions::wait(&self.store, input.ticket_id, input.revision_id, Duration::from_secs(20)) => result.map_err(tool_error)?,
        };
        Ok(Json(self.revision_status(revision)))
    }

    fn revision_status(&self, revision: revisions::Status) -> RevisionStatus {
        RevisionStatus {
            review_url: format!("{}/revisions/{}", self.base_url, revision.revision_id),
            revision,
        }
    }

    fn status(&self, plan: Version) -> PlanStatus {
        PlanStatus {
            review_url: format!("{}/reviews/{}", self.base_url, plan.version),
            plan,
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
) -> anyhow::Result<()> {
    let server = Server {
        store,
        base_url,
        tool_router: Server::tool_router(),
        requester_worktree: RequesterWorktree::LaunchDirectory,
        config: config.map(Arc::new),
    };
    server
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}

#[cfg(test)]
pub fn http_router(store: Store, base_url: String) -> axum::Router {
    http_router_with_config(store, base_url, None)
}

pub fn http_router_with_config(
    store: Store,
    base_url: String,
    config: Option<Config>,
) -> axum::Router {
    let config = config.map(Arc::new);
    let service = StreamableHttpService::new(
        move || {
            Ok(Server {
                store: store.clone(),
                base_url: base_url.clone(),
                tool_router: Server::tool_router(),
                requester_worktree: RequesterWorktree::SubmittedRoot,
                config: config.clone(),
            })
        },
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .enforce_origin_validation()
            .with_json_response(true),
    );
    axum::Router::new().route_service("/mcp", service)
}
