use std::{env, fs};

use anyhow::{Context, ensure};
use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use maud::{DOCTYPE, html};
use reqwest::Url;
use serde::Deserialize;

mod fabro;
mod markdown;
mod oidc;
mod ui;
mod routes {
    pub(crate) mod findings;
    pub(crate) mod plans;
    pub(crate) mod revisions;
    pub(crate) mod room;
}
use fabro::Fabro;

#[derive(Deserialize)]
struct Config {
    web: Web,
}

#[derive(Deserialize)]
struct Web {
    oidc: oidc::OidcConfig,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config_file = env::var_os("FACTORY_CONFIG")
        .context("set FACTORY_CONFIG to your Pocket ID configuration file")?;
    let config: Config = toml::from_str(&fs::read_to_string(config_file).context("reading Factory configuration")?)
        .map_err(|_| anyhow::anyhow!("invalid Factory configuration; expected [web.oidc] with issuer, client_id and public_url"))?;
    let origin = public_origin(&config.web.oidc.public_url)?;
    let fabro_origin =
        env::var("FABRO_ORIGIN").unwrap_or_else(|_| "https://fabro.brainhive.nl".into());
    let token_file = env::var_os("FABRO_TOKEN_FILE")
        .context("set FABRO_TOKEN_FILE to your Fabro dev token file")?;
    let fabro = Fabro::new(
        fabro_origin.parse()?,
        fs::read_to_string(token_file)
            .context("reading Fabro dev token")?
            .trim(),
    )?;
    let auth = oidc::Auth::discover(&config.web.oidc, &origin).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8401").await?;
    let app = authenticated(viewer().with_state(fabro), auth)?;
    eprintln!("Factory listening on 127.0.0.1:8401 behind {origin}");
    axum::serve(listener, app).await?;
    Ok(())
}

fn public_origin(input: &str) -> anyhow::Result<String> {
    let url = Url::parse(input).context("invalid OIDC public_url")?;
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "OIDC public_url must be an HTTPS origin"
    );
    Ok(url.origin().ascii_serialization())
}

fn authenticated(viewer: Router, auth: oidc::Auth) -> anyhow::Result<Router> {
    let host = auth
        .origin()
        .strip_prefix("https://")
        .context("invalid public origin")?
        .to_owned();
    Ok(viewer
        .route_layer(middleware::from_fn_with_state(
            auth.clone(),
            oidc::require_session,
        ))
        .merge(
            Router::new()
                .route(oidc::CALLBACK, get(oidc::callback))
                .with_state(auth),
        )
        .layer(middleware::from_fn_with_state(host, check_host))
        .route("/health", get(|| async { StatusCode::NO_CONTENT })))
}

async fn check_host(State(host): State<String>, request: Request, next: Next) -> Response {
    if !request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case(&host))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

fn viewer() -> Router<Fabro> {
    Router::new()
        .merge(routes::plans::router())
        .merge(routes::revisions::router())
        .merge(routes::room::router())
        .route(
            "/plan.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("assets/plan.css"),
                )
            }),
        )
        .route(
            "/inter-latin.woff2",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "font/woff2")],
                    include_bytes!("assets/inter-latin.woff2").as_slice(),
                )
            }),
        )
        .route(
            "/mermaid.js",
            get(|| async { javascript(include_str!("assets/mermaid.min.js")) }),
        )
        .route(
            "/diagrams.js",
            get(|| async { javascript(include_str!("assets/diagrams.js")) }),
        )
        .route(
            "/room.js",
            get(|| async { javascript(include_str!("assets/room.js")) }),
        )
}

fn javascript(source: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript")], source)
}

fn page(title: &str, context: &str, body: maud::Markup, scripts: &[&str]) -> Response {
    app_page(title, Some(context), maud::html! {}, body, scripts)
}

fn app_page(
    title: &str,
    context: Option<&str>,
    trailing: maud::Markup,
    body: maud::Markup,
    scripts: &[&str],
) -> Response {
    let app_header = ui::app_header(context, trailing);
    let page = html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · Factory" }
                link rel="stylesheet" href="/plan.css";
                @for script in scripts { script src=(script) defer {} }
            }
            body { (app_header) (body) }
        }
    };
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self'; connect-src 'self'; worker-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(page.into_string()),
    ).into_response()
}
