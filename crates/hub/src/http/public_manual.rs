use super::{
    AppState, background, bearer,
    public_validate::{
        authorization_problem_for, correlated, correlation, invalid_json, invalid_request, problem,
    },
};
use crate::store::PublicScope;
use crate::{
    model::{Event, MAX_PROMPT_BYTES},
    store::{
        Fault,
        public_manual::{Dispatch, Outcome},
    },
};
use axum::{
    Extension, Json,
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
    project_slug: String,
    expected_version_id: Option<Uuid>,
    trigger: String,
    actor: String,
    delivery_key: String,
    input: Value,
}

fn valid(value: &str, max: usize) -> bool {
    !value.is_empty() && value.chars().count() <= max && !value.chars().any(char::is_control)
}

pub(super) async fn dispatch(
    State(state): State<AppState>,
    Extension(grants): Extension<crate::project_grants::ProjectGrants>,
    request: Request<Body>,
) -> Response {
    let (parts, body) = request.into_parts();
    let id = correlation(&parts.headers);
    let auth = match bearer(&parts.headers) {
        Ok(auth) => auth.to_owned(),
        Err(fault) => return authorization_problem_for(id, fault, PublicScope::Dispatch.name()),
    };
    let store = state.store.clone();
    let key = auth.clone();
    let org = match background(move || store.public_org(&key, PublicScope::Dispatch)).await {
        Ok(org) => org,
        Err(fault) => return authorization_problem_for(id, fault, PublicScope::Dispatch.name()),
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
    let body = match to_bytes(body, 128 * 1024).await {
        Ok(body) => body,
        Err(_) => {
            return problem(
                id,
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_request",
                "Request too large",
                "The JSON request is limited to 128 KiB.",
                None,
            );
        }
    };
    if serde_json::from_slice::<Value>(&body).is_err() {
        return invalid_json(id);
    }
    let input: Input = match serde_json::from_slice(&body) {
        Ok(input) => input,
        Err(_) => {
            return invalid_request(
                id,
                json!([]),
                "Send the manual run fields without unknown or repeated fields.",
            );
        }
    };
    let name = input.trigger.trim().to_owned();
    let actor = input.actor.trim().to_owned();
    let delivery = input.delivery_key.trim().to_owned();
    for (field, value, max) in [
        ("projectSlug", input.project_slug.trim(), 100),
        ("trigger", &name, 200),
        ("actor", &actor, 200),
        ("deliveryKey", &delivery, 200),
    ] {
        if !valid(value, max) {
            return invalid_request(
                id,
                json!([field]),
                "Provide a nonempty value within the field limit, without control characters.",
            );
        }
    }
    let event = match input.input {
        Value::Null => Event::manual(Some(actor), String::new(), Default::default()),
        Value::String(prompt) if prompt.len() <= MAX_PROMPT_BYTES => {
            Event::manual(Some(actor), prompt, Default::default())
        }
        Value::Object(inputs)
            if inputs.len() <= 128
                && inputs.values().all(|value| {
                    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
                }) =>
        {
            Event::manual(Some(actor), String::new(), inputs.into_iter().collect())
        }
        _ => {
            return problem(
                id,
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "Invalid trigger input",
                "Use null, a prompt of at most 64 KiB, or an object of at most 128 scalar inputs.",
                None,
            );
        }
    };
    let result = background(move || {
        let outcome = state.store.public_manual_dispatch(Dispatch {
            grants: &grants,
            project: input.project_slug.trim(),
            org: &org,
            auth: &auth,
            name: &name,
            expected: input.expected_version_id,
            delivery: &delivery,
            event,
        })?;
        Ok((outcome, delivery, name))
    })
    .await;
    let (status, code, title, detail) = match result {
        Ok((
            Outcome::Dispatch {
                receipt,
                run,
                status,
            },
            delivery,
            name,
        )) => {
            return correlated(
                id,
                Json(
                    json!({"deliveryKey":delivery, "providerEventReceiptId":receipt,
                "triggerRunId":run,"configuredTriggerName":name,"workflowStatus":status}),
                )
                .into_response(),
            );
        }
        Ok((Outcome::ProjectMissing, _, _)) => (
            StatusCode::NOT_FOUND,
            "project_not_found",
            "Project not found",
            "No active project with that slug exists in the credential's organization.",
        ),
        Ok((Outcome::ConfigurationMissing, _, _)) => (
            StatusCode::NOT_FOUND,
            "configuration_not_found",
            "Configuration not found",
            "The requested configuration revision is not available.",
        ),
        Ok((Outcome::DaemonOffline, _, _)) => (
            StatusCode::CONFLICT,
            "daemon_offline",
            "Daemon offline",
            "The selected daemon is not connected. Reconnect it before retrying.",
        ),
        Ok((Outcome::GrantChanged, _, _)) => (
            StatusCode::FORBIDDEN,
            "project_grant_changed",
            "Project grant changed",
            "The selected configuration no longer matches the operator's grant.",
        ),
        Ok((Outcome::TriggerMissing, _, _)) => (
            StatusCode::NOT_FOUND,
            "trigger_not_found",
            "Trigger not found",
            "The active configuration has no matching manual trigger.",
        ),
        Ok((Outcome::ActorForbidden, _, _)) => (
            StatusCode::FORBIDDEN,
            "actor_forbidden",
            "Actor forbidden",
            "The configured manual trigger does not allow this actor.",
        ),
        Ok((Outcome::ConfigurationChanged, _, _)) => (
            StatusCode::CONFLICT,
            "configuration_changed",
            "Configuration changed",
            "expectedVersionId is not the configuration version selected for this delivery.",
        ),
        Ok((Outcome::Conflict, _, _)) => (
            StatusCode::CONFLICT,
            "dispatch_conflict",
            "Run not dispatched",
            "This delivery key cannot identify a matching run for the submitted request.",
        ),
        Ok((Outcome::InvalidInput, _, _)) => {
            return problem(
                id,
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "Invalid trigger input",
                "The run rejected the submitted input.",
                Some(
                    json!([{"path":["input"],"message":"The input does not match the trigger's declared inputs."}]),
                ),
            );
        }
        Err(fault @ (Fault::Unauthorized | Fault::Forbidden)) => {
            return authorization_problem_for(id, fault, PublicScope::Dispatch.name());
        }
        Err(Fault::Sql(_) | Fault::Internal) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "infrastructure_unavailable",
            "Service unavailable",
            "The operation could not reach durable storage. Retry the request later.",
        ),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Internal server error",
            "The operation failed unexpectedly. Contact the Hub operator with the request ID.",
        ),
    };
    problem(id, status, code, title, detail, None)
}
