use super::{
    AppState, background, bearer,
    public_validate::{correlated, correlation, invalid_json, invalid_request, problem},
};
use crate::{model, store::Fault};
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Path, State},
    http::{HeaderValue, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Deserializer};
use serde_json::json;
use std::collections::BTreeSet;

const LIMIT: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Permissions {
    expected_revision: i64,
    workspaces: Vec<String>,
    #[serde(default, deserialize_with = "present_token")]
    enrollment_token: Option<String>,
}

fn present_token<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

pub(super) async fn update(
    State(state): State<AppState>,
    Path(worker): Path<String>,
    request: Request<Body>,
) -> Response {
    let (parts, body) = request.into_parts();
    let id = correlation(&parts.headers);
    let Ok(auth) = bearer(&parts.headers).map(str::to_owned) else {
        return unauthorized(id);
    };
    if !parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
    {
        return invalid_json(id);
    }
    let Ok(bytes) = to_bytes(body, LIMIT).await else {
        return problem(
            id,
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request",
            "Request too large",
            "The JSON request is limited to 64 KiB.",
            None,
        );
    };
    let Ok(Permissions {
        expected_revision,
        workspaces,
        enrollment_token,
    }) = serde_json::from_slice(&bytes)
    else {
        return invalid_request(
            id,
            json!([]),
            "Provide expectedRevision, workspaces, and optional enrollmentToken without unknown or repeated fields.",
        );
    };
    if expected_revision < 0 {
        return invalid_request(
            id,
            json!(["expectedRevision"]),
            "Provide a nonnegative revision.",
        );
    }
    let count = workspaces.len();
    if count > 100
        || !workspaces
            .iter()
            .all(|id| model::valid_workspace(id) && !id.trim().is_empty())
    {
        return invalid_request(
            id,
            json!(["workspaces"]),
            "Provide up to 100 valid workspace IDs.",
        );
    }
    let workspaces: BTreeSet<_> = workspaces.into_iter().collect();
    if workspaces.len() != count {
        return invalid_request(id, json!(["workspaces"]), "Workspace IDs must be unique.");
    }
    match (workspaces.is_empty(), enrollment_token.as_deref()) {
        (true, None) => {}
        (false, Some(token))
            if token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()) => {}
        _ => {
            return invalid_request(
                id,
                json!(["enrollmentToken"]),
                "Provide a 64-character hexadecimal enrollment token for a nonempty workspace list only.",
            );
        }
    }
    match background(move || {
        state.store.set_worker_permissions(
            &worker,
            &auth,
            expected_revision,
            workspaces,
            enrollment_token.as_deref(),
        )
    })
    .await
    {
        Ok(info) => correlated(id, Json(info).into_response()),
        Err(Fault::Unauthorized | Fault::NotFound) => unauthorized(id),
        Err(Fault::Forbidden) => problem(
            id,
            StatusCode::FORBIDDEN,
            "forbidden",
            "Permission change denied",
            "The credential does not authorize this permission change.",
            None,
        ),
        Err(Fault::Conflict(_)) => problem(
            id,
            StatusCode::CONFLICT,
            "conflict",
            "Permission revision changed",
            "Read the current worker permissions before retrying.",
            None,
        ),
        Err(Fault::Invalid(_)) => {
            invalid_request(id, json!([]), "The permission change is invalid.")
        }
        Err(Fault::Sql(_)) => problem(
            id,
            StatusCode::SERVICE_UNAVAILABLE,
            "infrastructure_unavailable",
            "Service unavailable",
            "The operation could not reach durable storage. Retry the request later.",
            None,
        ),
        Err(_) => problem(
            id,
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Internal server error",
            "The operation failed unexpectedly. Contact the Hub operator with the request ID.",
            None,
        ),
    }
}

fn unauthorized(id: HeaderValue) -> Response {
    problem(
        id,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "Authentication required",
        "Provide a valid credential for the selected worker in the Authorization: Bearer header.",
        None,
    )
}
