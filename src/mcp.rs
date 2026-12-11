use std::time::Duration;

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
    git::RequesterWorktree,
    store::{self, Attribution, ClientIdentity, Error, Store, Submission, Version},
};

#[derive(Clone)]
struct Server {
    store: Store,
    base_url: String,
    tool_router: ToolRouter<Self>,
    requester_worktree: RequesterWorktree,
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

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Submit plans for human review and read decisions. Do not implement without checking the current approved version and its Git worktree.")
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
        let peer = context
            .peer
            .peer_info()
            .ok_or_else(|| ErrorData::internal_error("Missing MCP client identity", None))?;
        let mcp_client = ClientIdentity {
            name: peer.client_info.name.clone(),
            version: peer.client_info.version.clone(),
        };
        let harness =
            crate::harness::resolve(input.harness.as_ref(), &mcp_client).map_err(tool_error)?;
        let agent_name = harness.name.clone();
        let agent_version = harness.version.clone();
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
                        agent_name,
                        agent_version,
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

    fn status(&self, plan: Version) -> PlanStatus {
        PlanStatus {
            review_url: format!("{}/reviews/{}", self.base_url, plan.version),
            plan,
        }
    }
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

pub async fn serve_stdio(store: Store, base_url: String) -> anyhow::Result<()> {
    let server = Server {
        store,
        base_url,
        tool_router: Server::tool_router(),
        requester_worktree: RequesterWorktree::LaunchDirectory,
    };
    server
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}

pub fn http_router(store: Store, base_url: String) -> axum::Router {
    let service = StreamableHttpService::new(
        move || {
            Ok(Server {
                store: store.clone(),
                base_url: base_url.clone(),
                tool_router: Server::tool_router(),
                requester_worktree: RequesterWorktree::SubmittedRoot,
            })
        },
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .enforce_origin_validation()
            .with_json_response(true),
    );
    axum::Router::new().route_service("/mcp", service)
}
