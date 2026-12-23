use std::{net::Ipv4Addr, path::PathBuf};

use anyhow::Context;
use clap::{Parser, Subcommand};
use tokio::net::TcpListener;

use crate::{agent_config, check_worker, git, mcp, review_cli, store, web};

#[derive(Parser)]
#[command(about = "Software Factory — plan review for Pi and Git worktrees")]
struct Args {
    #[arg(
        long,
        global = true,
        env = "AGENTS_DB",
        default_value = ".agents/plans.sqlite3"
    )]
    db: PathBuf,
    #[arg(long, global = true, env = "AGENTS_PORT", default_value_t = 8401, value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,
    /// IPv4 address to bind the review server to without OIDC.
    #[arg(long, global = true, env = "AGENTS_BIND", default_value = "127.0.0.1")]
    bind: Ipv4Addr,
    /// Browser hostname for review links and allowed requests (without a port).
    #[arg(long, global = true, env = "AGENTS_REVIEW_HOST", value_parser = parse_review_host)]
    review_host: Option<String>,
    /// Override the trusted config at ~/.config/software-factory/factory.toml.
    #[arg(long, global = true, env = "AGENTS_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the review server (the default).
    Web {
        /// Run only the web server; use the worker subcommand in a separate process.
        #[arg(long)]
        no_worker: bool,
    },
    /// Review a Git revision locally without the Factory server or database.
    Review(review_cli::Args),
    /// Requeue the saved agent checks for the exact current pending plan.
    RetryPlan {
        /// Exact Factory plan version ID (not the displayed version number).
        version: i64,
    },
    /// Run the agent worker independently of the web server.
    Worker,
    /// Start the MCP server over standard input/output.
    Mcp,
    /// Start MCP over Streamable HTTP on loopback.
    McpHttp {
        #[arg(long, env = "AGENTS_MCP_PORT", default_value_t = 8402, value_parser = clap::value_parser!(u16).range(1..))]
        mcp_port: u16,
    },
}

fn parse_review_host(host: &str) -> Result<String, &'static str> {
    if host.is_empty()
        || host == "0.0.0.0"
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
    {
        return Err("expected a hostname or IPv4 address without a scheme or port");
    }
    Ok(host.to_ascii_lowercase())
}

pub async fn run_factory() -> anyhow::Result<()> {
    let args = Args::parse();
    let command = args.command.unwrap_or(Command::Web { no_worker: false });
    let authority = |host: &str| match args.port {
        80 => host.to_owned(),
        port => format!("{host}:{port}"),
    };
    let review_authority = authority(args.review_host.as_deref().unwrap_or("127.0.0.1"));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let agent_config::FactoryConfig {
        agents: config,
        web: web_config,
        workflow,
    } = agent_config::FactoryConfig::discover(args.config.as_deref(), home.as_deref())?;
    let public_url = web_config
        .oidc
        .as_ref()
        .map(|oidc| oidc.origin())
        .transpose()?;
    if matches!(command, Command::Web { .. })
        && !args.bind.is_loopback()
        && args.review_host.is_none()
        && public_url.is_none()
    {
        anyhow::bail!("set --review-host when binding outside loopback");
    }
    let base_url = public_url.as_ref().map_or_else(
        || format!("http://{review_authority}"),
        |url| url.origin().ascii_serialization(),
    );
    let open_store = || {
        store::Store::open(args.db.clone())
            .with_context(|| format!("opening database {}", args.db.display()))
    };
    match command {
        Command::Review(review) => review_cli::run(review, config).await?,
        Command::RetryPlan { version } => {
            anyhow::ensure!(
                config.is_some(),
                "Retry requires a configured agent worker."
            );
            let count = open_store()?
                .run(move |conn| check_worker::retry_plan(conn, version))
                .await?;
            println!("Requeued {count} agent checks: {base_url}/reviews/{version}");
        }
        Command::Web { no_worker } => {
            let oidc = if let Some(config) = &web_config.oidc {
                Some(web::oidc::Auth::discover(config, &base_url).await?)
            } else {
                None
            };
            let bind = if oidc.is_some() {
                Ipv4Addr::LOCALHOST
            } else {
                args.bind
            };
            let store = open_store()?;
            let listener = TcpListener::bind((bind, args.port))
                .await
                .context("binding review server")?;
            let mut allowed_hosts = vec![review_authority];
            if let Some(url) = &public_url {
                allowed_hosts = vec![url.authority().into()];
            } else if args.review_host.is_none() {
                allowed_hosts.push(authority("localhost"));
            }
            let lan_listener = if let Some(ip) = web_config
                .lan_bind
                .filter(|_| oidc.is_none() && !bind.is_loopback())
            {
                let host = authority(&ip.to_string());
                if !allowed_hosts.contains(&host) {
                    allowed_hosts.push(host.clone());
                }
                if ip == bind || bind.is_unspecified() {
                    None
                } else {
                    let listener = TcpListener::bind((ip, args.port))
                        .await
                        .with_context(|| format!("binding LAN review listener on {host}"))?;
                    eprintln!("Software Factory also listening on {host} (LAN)");
                    Some(listener)
                }
            } else {
                None
            };
            if oidc.is_none() && !bind.is_loopback() {
                eprintln!("Warning: the review server has no authentication.");
            }
            eprintln!(
                "Software Factory listening on {}:{}; review URL: {base_url}",
                bind, args.port
            );
            let review_checks = config.clone().map(std::sync::Arc::new);
            let worker = config
                .filter(|_| !no_worker)
                .map(|config| tokio::spawn(check_worker::work(store.clone(), config)));
            let slack =
                web::slack::start(&store, &base_url, web_config.slack_webhook_file.as_deref())
                    .await;
            let mut router = web::browser_router(store, allowed_hosts, git::reviewer_name(), oidc)
                .layer(axum::Extension(web_config));
            if let Some(config) = review_checks {
                router = router.layer(axum::Extension(config));
            }
            let served = if let Some(lan) = lan_listener {
                tokio::select! {
                    result = axum::serve(listener, router.clone()) => result,
                    result = axum::serve(lan, router) => result,
                }
            } else {
                axum::serve(listener, router).await
            };
            if let Some(worker) = worker {
                worker.abort();
            }
            if let Some(slack) = slack {
                slack.abort();
            }
            served?;
        }
        Command::Worker => {
            let store = open_store()?;
            if let Some(config) = config {
                eprintln!("Software Factory agent worker running.");
                check_worker::work(store, config).await;
            } else {
                eprintln!("Software Factory agent worker idle: no agent runner configured.");
                std::future::pending::<()>().await;
            }
        }
        Command::Mcp => mcp::serve_stdio(open_store()?, base_url, config, workflow).await?,
        Command::McpHttp { mcp_port } => {
            let store = open_store()?;
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, mcp_port))
                .await
                .context("binding loopback MCP server")?;
            eprintln!("MCP listening at http://127.0.0.1:{mcp_port}/mcp; review URL: {base_url}");
            axum::serve(
                listener,
                mcp::http_router_with_config(store, base_url, config, workflow),
            )
            .await?;
        }
    }
    Ok(())
}
