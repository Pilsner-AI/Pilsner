use super::{
    AppState, background, bearer,
    public_validate::{
        authorization_problem_for, correlated, correlation, invalid_json, invalid_request, problem,
    },
};
use crate::{
    model,
    store::{Fault, PublicScope, now_ms},
};
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const REDEEM_LIMIT: usize = 64 * 1024;

pub(super) async fn issue(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let id = correlation(&headers);
    let scope = PublicScope::Enroll.name();
    let auth = match bearer(&headers) {
        Ok(auth) => auth.to_owned(),
        Err(fault) => return authorization_problem_for(id, fault, scope),
    };
    match background(move || state.store.issue_enrollment(&auth, now_ms)).await {
        Ok((token, expires_ms)) => {
            let Some(expires) = chrono::DateTime::from_timestamp_millis(expires_ms) else {
                return internal(id);
            };
            let expires = expires.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            correlated(
                id,
                (
                    StatusCode::CREATED,
                    Json(json!({"token": token, "expiresAt": expires})),
                )
                    .into_response(),
            )
        }
        Err(fault @ (Fault::Unauthorized | Fault::Forbidden)) => {
            authorization_problem_for(id, fault, scope)
        }
        Err(Fault::RateLimit) => {
            let mut response = problem(
                id,
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "Too many pending enrollments",
                "Finish an outstanding enrollment or wait for its token to expire.",
                None,
            );
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
            response
        }
        Err(Fault::Sql(_)) => unavailable(id),
        Err(_) => internal(id),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Redemption {
    name: String,
    #[serde(default)]
    workspaces: Vec<String>,
}

pub(super) async fn redeem(State(state): State<AppState>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let id = correlation(&parts.headers);
    let Ok(auth) = bearer(&parts.headers).map(str::to_owned) else {
        return invalid_token(id);
    };
    let json_media_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
    if !json_media_type {
        return invalid_json(id);
    }
    let Ok(bytes) = to_bytes(body, REDEEM_LIMIT).await else {
        return problem(
            id,
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request",
            "Request too large",
            "The JSON request is limited to 64 KiB.",
            None,
        );
    };
    if serde_json::from_slice::<Value>(&bytes).is_err() {
        return invalid_json(id);
    }
    let Ok(Redemption { name, workspaces }) = serde_json::from_slice(&bytes) else {
        return invalid_request(
            id,
            json!([]),
            "Provide name and optional workspaces without unknown or repeated fields.",
        );
    };
    if !model::valid_slug(&name) {
        return invalid_request(id, json!(["name"]), "Provide a valid worker name.");
    }
    let count = workspaces.len();
    if count > 100
        || !workspaces
            .iter()
            .all(|workspace| model::valid_workspace(workspace))
    {
        return invalid_request(
            id,
            json!(["workspaces"]),
            "Provide up to 100 valid workspace IDs.",
        );
    }
    let workspaces = workspaces.into_iter().collect::<BTreeSet<_>>();
    if workspaces.len() != count {
        return invalid_request(id, json!(["workspaces"]), "Workspace IDs must be unique.");
    }
    match background(move || {
        state
            .store
            .redeem_enrollment(&auth, &name, workspaces, now_ms)
    })
    .await
    {
        Ok(worker) => correlated(id, (StatusCode::CREATED, Json(worker)).into_response()),
        Err(Fault::Unauthorized | Fault::Forbidden | Fault::NotFound) => invalid_token(id),
        Err(Fault::Conflict(_)) => problem(
            id,
            StatusCode::CONFLICT,
            "conflict",
            "Enrollment conflict",
            "The request conflicts with an existing worker or enrollment.",
            None,
        ),
        Err(Fault::Invalid(_)) => invalid_request(
            id,
            json!([]),
            "The worker name or workspace list is invalid.",
        ),
        Err(Fault::Sql(_)) => unavailable(id),
        Err(_) => internal(id),
    }
}

fn invalid_token(id: HeaderValue) -> Response {
    problem(
        id,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "Authentication required",
        "Provide an unused, unexpired enrollment token in the Authorization: Bearer header.",
        None,
    )
}

fn unavailable(id: HeaderValue) -> Response {
    problem(
        id,
        StatusCode::SERVICE_UNAVAILABLE,
        "infrastructure_unavailable",
        "Service unavailable",
        "The operation could not reach durable storage. Retry the request later.",
        None,
    )
}

fn internal(id: HeaderValue) -> Response {
    problem(
        id,
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "Internal server error",
        "The operation failed unexpectedly. Contact the Hub operator with the request ID.",
        None,
    )
}
