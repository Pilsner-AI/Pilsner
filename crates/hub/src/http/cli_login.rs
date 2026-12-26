use super::{AppState, background, bearer};
use crate::store::{Fault, cli_login::Decision, now_ms};
use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, DefaultBodyLimit, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::json;
use std::net::SocketAddr;

#[derive(Clone)]
pub struct LoginOrigin(Option<String>);

impl LoginOrigin {
    pub(super) fn into_url(self) -> Option<String> {
        self.0
    }

    pub fn new(selected: Option<&str>, listener: SocketAddr) -> anyhow::Result<Self> {
        let Some(raw) = selected else {
            return Ok(Self(
                listener
                    .ip()
                    .is_loopback()
                    .then(|| format!("http://{listener}")),
            ));
        };
        let url = reqwest::Url::parse(raw)?;
        let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
        anyhow::ensure!(
            (url.scheme() == "https" || (local && url.scheme() == "http"))
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none(),
            "Hub public origin must be an HTTPS origin, or HTTP on loopback"
        );
        Ok(Self(Some(url.origin().ascii_serialization())))
    }
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/cli-login",
            get(async || Html(include_str!("../cli_login.html"))),
        )
        .route(
            "/cli-login.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../cli_login.css"),
                )
            }),
        )
        .route(
            "/cli-login.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../cli_login.js"),
                )
            }),
        )
        .route(
            "/pilsner-glass.svg",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../pilsner-glass.svg"),
                )
            }),
        )
        .route("/api/v1/cli-authorizations", post(start))
        .route("/api/v1/cli-authorizations/poll", post(poll))
        .route("/api/v1/cli-authorizations/decision", post(decide))
        .layer(DefaultBodyLimit::max(4096))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Poll {
    device_code: String,
}

fn invalid() -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error":"invalid_request"})),
    )
        .into_response()
}

async fn start(
    State(state): State<AppState>,
    Extension(origin): Extension<LoginOrigin>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    input: Result<Json<Empty>, JsonRejection>,
) -> Result<Response, Fault> {
    if input.is_err() {
        return Ok(invalid());
    }
    // Never construct approval links from a request's Host or forwarded headers.
    let Some(origin) = origin.0 else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":"public_origin_unavailable"})),
        )
            .into_response());
    };
    let result = background(move || {
        state
            .store
            .start_cli_login(&peer.ip().to_string(), now_ms())
    })
    .await?;
    let expires = DateTime::<Utc>::from_timestamp_millis(result.expires)
        .ok_or(Fault::Internal)?
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let login = format!("{origin}/cli-login");
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "deviceCode":result.device,"userCode":result.user,"verificationUri":login,
            "verificationUriComplete":format!("{login}?code={}",result.user),
            "expiresAt":expires,"interval":result.interval
        })),
    )
        .into_response())
}

async fn poll(
    State(state): State<AppState>,
    input: Result<Json<Poll>, JsonRejection>,
) -> Result<Response, Fault> {
    let Ok(Json(input)) = input else {
        return Ok(invalid());
    };
    if !(32..=200).contains(&input.device_code.len()) {
        return Ok(invalid());
    }
    let value =
        background(move || state.store.poll_cli_login(&input.device_code, now_ms())).await?;
    Ok(Json(value).into_response())
}

async fn decide(
    State(state): State<AppState>,
    headers: HeaderMap,
    input: Result<Json<Decision>, JsonRejection>,
) -> Result<Response, Fault> {
    let Ok(Json(input)) = input else {
        return Ok(invalid());
    };
    let auth = bearer(&headers)?.to_owned();
    match background(move || state.store.decide_cli_login(&auth, input, now_ms())).await {
        Ok(status) => Ok(Json(json!({"status":status})).into_response()),
        Err(Fault::Invalid(_)) => Ok(invalid()),
        Err(fault) => Err(fault),
    }
}
