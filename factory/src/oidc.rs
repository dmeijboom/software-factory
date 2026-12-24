use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use axum::{
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use openidconnect::{
    AuthorizationCode, ClientId, CsrfToken, HttpRequest, HttpResponse, IssuerUrl, Nonce,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, TokenResponse,
    core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata},
};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;

#[derive(Deserialize)]
pub(crate) struct OidcConfig {
    pub(crate) issuer: String,
    pub(crate) client_id: String,
    pub(crate) public_url: String,
}

pub(super) const CALLBACK: &str = "/auth/callback";
const FLOW_COOKIE: &str = "__Host-factory-login";
const SESSION_COOKIE: &str = "__Host-factory-session";
const FLOW_SECONDS: u64 = 300;
const SESSION_SECONDS: u64 = 8 * 3600;
const MAX_ENTRIES: usize = 4096;

#[derive(Clone)]
pub(crate) struct Auth(Arc<Inner>);

struct Inner {
    origin: String,
    client: CoreClient,
    http: reqwest::Client,
    flows: Mutex<HashMap<String, (Instant, Flow)>>,
    sessions: Mutex<HashMap<String, Instant>>,
}

struct Flow {
    state: CsrfToken,
    nonce: Nonce,
    verifier: PkceCodeVerifier,
    return_to: String,
}

impl Auth {
    pub(crate) async fn discover(config: &OidcConfig, origin: &str) -> anyhow::Result<Self> {
        let issuer = IssuerUrl::new(config.issuer.clone()).context("invalid web.oidc.issuer")?;
        ensure!(
            issuer.url().scheme() == "https",
            "web.oidc.issuer must use HTTPS"
        );
        ensure!(
            !config.client_id.trim().is_empty(),
            "web.oidc.client_id is empty"
        );
        let http = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()?;
        let provider = CoreProviderMetadata::discover_async(issuer, |request| send(&http, request))
            .await
            .context("discovering OIDC provider")?;
        ensure!(
            provider.authorization_endpoint().url().scheme() == "https",
            "OIDC authorization endpoint must use HTTPS"
        );
        ensure!(
            provider
                .token_endpoint()
                .is_some_and(|url| url.url().scheme() == "https"),
            "OIDC token endpoint must use HTTPS"
        );
        let client = CoreClient::from_provider_metadata(
            provider,
            ClientId::new(config.client_id.clone()),
            None,
        )
        .set_redirect_uri(RedirectUrl::new(format!("{origin}{CALLBACK}"))?);
        Ok(Self::new(origin.to_owned(), client, http))
    }

    fn new(origin: String, client: CoreClient, http: reqwest::Client) -> Self {
        Self(Arc::new(Inner {
            origin,
            client,
            http,
            flows: Mutex::default(),
            sessions: Mutex::default(),
        }))
    }

    pub(super) fn origin(&self) -> &str {
        &self.0.origin
    }
}

async fn send(
    client: &reqwest::Client,
    request: HttpRequest,
) -> Result<HttpResponse, std::io::Error> {
    send_request(client, request)
        .await
        .map_err(|error| std::io::Error::other(error.into_boxed_dyn_error()))
}

async fn send_request(
    client: &reqwest::Client,
    request: HttpRequest,
) -> anyhow::Result<HttpResponse> {
    let mut builder = client
        .request(request.method.as_str().parse()?, request.url)
        .body(request.body);
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_bytes());
    }
    let response = builder.send().await?;
    let mut result = HttpResponse {
        status_code: response.status().as_u16().try_into()?,
        headers: Default::default(),
        body: Vec::new(),
    };
    if let Some(value) = response.headers().get(header::CONTENT_TYPE) {
        result
            .headers
            .insert("content-type", value.as_bytes().try_into()?);
    }
    result.body = response.bytes().await?.to_vec();
    Ok(result)
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

fn set_cookie(response: &mut Response, name: &str, value: &str, seconds: u64) {
    let cookie =
        format!("{name}={value}; Path=/; Max-Age={seconds}; Secure; HttpOnly; SameSite=Lax");
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

pub(super) async fn require_session(
    State(auth): State<Auth>,
    request: Request,
    next: Next,
) -> Response {
    let signed_in = match cookie(request.headers(), SESSION_COOKIE) {
        Some(id) => auth
            .0
            .sessions
            .lock()
            .await
            .get(id)
            .is_some_and(|expiry| *expiry > Instant::now()),
        None => false,
    };
    if signed_in {
        if request.method() == Method::POST {
            let mut origins = request.headers().get_all(header::ORIGIN).iter();
            if origins.next().and_then(|value| value.to_str().ok()) != Some(auth.origin())
                || origins.next().is_some()
            {
                return StatusCode::FORBIDDEN.into_response();
            }
        }
        return next.run(request).await;
    }
    if request.method() != Method::GET || request.uri().path().starts_with("/room/") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut flows = auth.0.flows.lock().await;
    let now = Instant::now();
    flows.retain(|_, (expiry, _)| *expiry > now);
    if let Some(id) = cookie(request.headers(), FLOW_COOKIE) {
        flows.remove(id);
    }
    if flows.len() >= MAX_ENTRIES {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let (url, state, nonce) = auth
        .0
        .client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .set_pkce_challenge(challenge)
        .url();
    let id = CsrfToken::new_random().secret().clone();
    let return_to = request
        .uri()
        .path_and_query()
        .map_or("/", |path| path.as_str());
    let return_to = if return_to.starts_with('/')
        && !return_to.starts_with("//")
        && !return_to.contains('\\')
    {
        return_to
    } else {
        "/"
    }
    .to_owned();
    flows.insert(
        id.clone(),
        (
            now + Duration::from_secs(FLOW_SECONDS),
            Flow {
                state,
                nonce,
                verifier,
                return_to,
            },
        ),
    );
    let mut response = Redirect::to(url.as_str()).into_response();
    set_cookie(&mut response, FLOW_COOKIE, &id, FLOW_SECONDS);
    response
}

#[derive(Deserialize)]
pub(super) struct Callback {
    code: Option<AuthorizationCode>,
    state: Option<CsrfToken>,
}

pub(super) async fn callback(
    State(auth): State<Auth>,
    headers: HeaderMap,
    Query(query): Query<Callback>,
) -> Response {
    let denied = || {
        (
            StatusCode::UNAUTHORIZED,
            "Sign-in failed. Open the review URL again to retry.",
        )
            .into_response()
    };
    let (Some(code), Some(state), Some(id)) =
        (query.code, query.state, cookie(&headers, FLOW_COOKIE))
    else {
        return denied();
    };
    let flow = {
        let mut flows = auth.0.flows.lock().await;
        if !flows.get(id).is_some_and(|(expiry, flow)| {
            *expiry > Instant::now()
                && bool::from(
                    flow.state
                        .secret()
                        .as_bytes()
                        .ct_eq(state.secret().as_bytes()),
                )
        }) {
            return denied();
        }
        flows.remove(id).map(|(_, flow)| flow)
    };
    let Some(flow) = flow else { return denied() };
    let Ok(tokens) = auth
        .0
        .client
        .exchange_code(code)
        .set_pkce_verifier(flow.verifier)
        .request_async(|request| send(&auth.0.http, request))
        .await
    else {
        return denied();
    };
    if !tokens.id_token().is_some_and(|token| {
        token
            .claims(&auth.0.client.id_token_verifier(), &flow.nonce)
            .is_ok()
    }) {
        return denied();
    }
    let mut sessions = auth.0.sessions.lock().await;
    let now = Instant::now();
    sessions.retain(|_, expiry| *expiry > now);
    if let Some(id) = cookie(&headers, SESSION_COOKIE) {
        sessions.remove(id);
    }
    if sessions.len() >= MAX_ENTRIES {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let session = CsrfToken::new_random().secret().clone();
    sessions.insert(session.clone(), now + Duration::from_secs(SESSION_SECONDS));
    let mut response =
        Redirect::to(&format!("{}{}", auth.origin(), flow.return_to)).into_response();
    set_cookie(&mut response, FLOW_COOKIE, "", 0);
    set_cookie(&mut response, SESSION_COOKIE, &session, SESSION_SECONDS);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Form, Json, Router, body::Body, routing::post};
    use openidconnect::{
        AuthUrl, EmptyAdditionalProviderMetadata, JsonWebKeySetUrl, PrivateSigningKey, TokenUrl,
        core::{
            CoreEdDsaPrivateSigningKey, CoreIdToken, CoreIdTokenClaims, CoreJsonWebKeySet,
            CoreJwsSigningAlgorithm,
        },
    };
    use serde_json::json;
    use tower::ServiceExt;

    #[tokio::test]
    async fn web_login_requires_pkce_and_a_browser_bound_callback() -> anyhow::Result<()> {
        const ORIGIN: &str = "https://factory.example";
        const HOST: &str = "factory.example";
        const ISSUER: &str = "https://id.example";
        const REVIEW: &str = "/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/plan";
        let key = CoreEdDsaPrivateSigningKey::from_ed25519_pem(
            "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEICWeYPLxoZKHZlQ6rkBi11E9JwchynXtljATLqym/XS9\n-----END PRIVATE KEY-----\n",
            None,
        ).map_err(anyhow::Error::msg)?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let provider = CoreProviderMetadata::new(
            IssuerUrl::new(ISSUER.into())?,
            AuthUrl::new(format!("{ISSUER}/authorize"))?,
            JsonWebKeySetUrl::new(format!("{ISSUER}/jwks"))?,
            vec![],
            vec![],
            vec![CoreJwsSigningAlgorithm::EdDsaEd25519],
            EmptyAdditionalProviderMetadata {},
        )
        .set_token_endpoint(Some(TokenUrl::new(format!(
            "http://{}/token",
            listener.local_addr()?
        ))?))
        .set_jwks(CoreJsonWebKeySet::new(vec![key.as_verification_key()]));
        let client =
            CoreClient::from_provider_metadata(provider, ClientId::new("factory".into()), None)
                .set_redirect_uri(RedirectUrl::new(format!("{ORIGIN}{CALLBACK}"))?);
        let auth = Auth::new(ORIGIN.into(), client, reqwest::Client::new());
        let app = crate::authenticated(
            crate::viewer().with_state(crate::fabro::Fabro::test_client()),
            auth,
        )?;
        let request = |method, path: &str| {
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::HOST, HOST)
        };
        let response = app
            .clone()
            .oneshot(request(Method::GET, REVIEW).body(Body::empty())?)
            .await?;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let location = reqwest::Url::parse(response.headers()[header::LOCATION].to_str()?)?;
        let params: HashMap<_, _> = location.query_pairs().into_owned().collect();
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["scope"], "openid");
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["redirect_uri"], format!("{ORIGIN}{CALLBACK}"));
        let flow_header = response.headers()[header::SET_COOKIE].to_str()?;
        assert!(flow_header.starts_with(FLOW_COOKIE));
        assert!(flow_header.ends_with("; Secure; HttpOnly; SameSite=Lax"));
        let flow = flow_header
            .split(';')
            .next()
            .context("missing flow cookie")?;
        let callback = |state: &str| format!("{CALLBACK}?code=test-code&state={state}");
        for (state, cookie) in [("wrong", flow), (&params["state"][..], "")] {
            let response = app
                .clone()
                .oneshot(
                    request(Method::GET, &callback(state))
                        .header(header::COOKIE, cookie)
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let claims: CoreIdTokenClaims = serde_json::from_value(json!({
            "iss": ISSUER, "aud": "factory", "sub": "reviewer", "exp": now + 300,
            "iat": now, "nonce": params["nonce"],
        }))?;
        let token = CoreIdToken::new(
            claims,
            &key,
            CoreJwsSigningAlgorithm::EdDsaEd25519,
            None,
            None,
        )?;
        let challenge = params["code_challenge"].clone();
        let provider = Router::new().route("/token", post(move |Form(form): Form<HashMap<String, String>>| async move {
            assert_eq!(form["code"], "test-code");
            assert_eq!(form["client_id"], "factory");
            let verifier = PkceCodeVerifier::new(form["code_verifier"].clone());
            assert_eq!(PkceCodeChallenge::from_code_verifier_sha256(&verifier).as_str(), challenge);
            Json(json!({"access_token": "unused", "token_type": "Bearer", "id_token": token}))
        }));
        let provider = tokio::spawn(async move { axum::serve(listener, provider).await });
        let login = || {
            request(Method::GET, &callback(&params["state"]))
                .header(header::COOKIE, flow)
                .body(Body::empty())
        };
        let response = app.clone().oneshot(login()?).await?;
        provider.abort();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers()[header::LOCATION],
            format!("{ORIGIN}{REVIEW}")
        );
        let session = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with(SESSION_COOKIE))
            .context("missing session cookie")?;
        assert!(session.ends_with("; Secure; HttpOnly; SameSite=Lax"));
        let session = session.split(';').next().context("missing session")?;
        let response = app.clone().oneshot(login()?).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let authenticated = app
            .clone()
            .oneshot(
                request(Method::GET, "/plan.css")
                    .header(header::COOKIE, session)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(authenticated.status(), StatusCode::OK);
        for (cookie, origin, status) in [
            (None, Some(ORIGIN), StatusCode::UNAUTHORIZED),
            (Some(session), None, StatusCode::FORBIDDEN),
            (Some(session), Some("null"), StatusCode::FORBIDDEN),
            (
                Some(session),
                Some("https://other.example"),
                StatusCode::FORBIDDEN,
            ),
            (
                Some(session),
                Some(ORIGIN),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let mut post = request(Method::POST, REVIEW)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            if let Some(value) = origin {
                post = post.header(header::ORIGIN, value);
            }
            if let Some(value) = cookie {
                post = post.header(header::COOKIE, value);
            }
            let response = app
                .clone()
                .oneshot(post.body(Body::from("decision=bad"))?)
                .await?;
            assert_eq!(response.status(), status);
        }
        for path in ["/room/events", "/room/runs"] {
            let response = app
                .clone()
                .oneshot(request(Method::GET, path).body(Body::empty())?)
                .await?;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::HOST, "localhost")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        Ok(())
    }
}
