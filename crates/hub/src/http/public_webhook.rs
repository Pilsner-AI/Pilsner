use super::{
    AppState, background, bearer,
    public_validate::{authorization_problem_for, correlated, correlation, invalid_json, problem},
};
use crate::store::Fault;
use crate::store::PublicScope;
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::State,
    http::{Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Input {
    trigger_id: Uuid,
}

pub(super) async fn rotate(State(state): State<AppState>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let id = correlation(&parts.headers);
    let auth = match bearer(&parts.headers) {
        Ok(auth) => auth.to_owned(),
        Err(fault) => return authorization_problem_for(id, fault, PublicScope::Install.name()),
    };
    let store = state.store.clone();
    let credential = auth.clone();
    if let Err(fault) =
        background(move || store.public_org(&credential, PublicScope::Install)).await
    {
        return authorization_problem_for(id, fault, PublicScope::Install.name());
    }
    if !parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
    {
        return invalid_json(id);
    }
    let Ok(body) = to_bytes(body, 32 * 1024).await else {
        return problem(
            id,
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request",
            "Request too large",
            "The JSON request is limited to 32 KiB.",
            None,
        );
    };
    if serde_json::from_slice::<Value>(&body).is_err() {
        return invalid_json(id);
    }
    let Ok(input) = serde_json::from_slice::<Input>(&body) else {
        return problem(
            id,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
            "Invalid request",
            "Provide a triggerId UUID without unknown or repeated fields.",
            None,
        );
    };
    match background(move || state.store.rotate_public_webhook(&auth, input.trigger_id)).await {
        Ok((path, secret)) => correlated(
            id,
            Json(json!({"path":path,"secret":secret})).into_response(),
        ),
        Err(fault @ (Fault::Unauthorized | Fault::Forbidden)) => {
            authorization_problem_for(id, fault, PublicScope::Install.name())
        }
        Err(Fault::NotFound) => problem(
            id,
            StatusCode::NOT_FOUND,
            "not_found",
            "Webhook trigger not found",
            "No webhook trigger with this ID belongs to the organization.",
            None,
        ),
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
