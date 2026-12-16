use super::{AppState, background, bearer};
use crate::{
    ingress::NativeIngress,
    model::{Trigger, valid_slug},
    store::Fault,
};
use axum::{
    Extension, Json,
    body::{Body, to_bytes},
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_REQUEST: usize = 256 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    yaml: String,
}

fn correlation(headers: &HeaderMap) -> HeaderValue {
    headers
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .and_then(|value| HeaderValue::from_str(value).ok())
        .unwrap_or_else(|| HeaderValue::from_str(&uuid::Uuid::new_v4().to_string()).unwrap())
}

fn correlated(id: HeaderValue, mut response: Response) -> Response {
    response.headers_mut().insert("x-request-id", id);
    response
}

fn problem(
    request_id: HeaderValue,
    status: StatusCode,
    code: &str,
    title: &str,
    detail: &str,
    issues: Option<Value>,
) -> Response {
    let mut body = json!({
        "type":format!("https://paseo.sh/problems/{}", code.replace('_', "-")),
        "title":title,"status":status.as_u16(),"detail":detail,"code":code,
        "requestId":request_id.to_str().unwrap_or_default(),
    });
    if let Some(issues) = issues {
        body["issues"] = issues;
    }
    let mut response = correlated(request_id, (status, Json(body)).into_response());
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    if status == StatusCode::UNAUTHORIZED {
        headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

fn authorization_problem(id: HeaderValue, fault: Fault) -> Response {
    match fault {
        Fault::Unauthorized => problem(
            id,
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authentication required",
            "Provide an active Hub organization credential in the Authorization: Bearer header.",
            None,
        ),
        Fault::Forbidden => problem(
            id,
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            "Insufficient scope",
            "This operation requires the Pilsner configure scope.",
            None,
        ),
        _ => problem(
            id,
            StatusCode::SERVICE_UNAVAILABLE,
            "authentication_unavailable",
            "Authentication unavailable",
            "Bearer-credential authentication is currently unavailable. Retry the request later.",
            None,
        ),
    }
}

fn invalid_json(id: HeaderValue) -> Response {
    problem(
        id,
        StatusCode::BAD_REQUEST,
        "invalid_json",
        "Invalid JSON",
        "Send a JSON request body using Content-Type: application/json.",
        None,
    )
}

fn invalid_request(id: HeaderValue, path: Value, message: &str) -> Response {
    problem(
        id,
        StatusCode::BAD_REQUEST,
        "invalid_request",
        "Invalid request",
        "The request body contains invalid fields.",
        Some(json!([{"path":path,"message":message}])),
    )
}

pub(super) async fn method_not_allowed(h: HeaderMap) -> Response {
    wrong_method(&h, "POST")
}

pub(super) async fn list_method_not_allowed(h: HeaderMap) -> Response {
    wrong_method(&h, "GET")
}

fn wrong_method(headers: &HeaderMap, allow: &'static str) -> Response {
    let mut response = problem(
        correlation(headers),
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "Method not allowed",
        "Use one of the methods listed in the Allow response header.",
        None,
    );
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

const DEFAULT_PAGE: i64 = 25;
const MAX_PAGE: i64 = 50;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListQuery {
    limit: Option<i64>,
    after: Option<String>,
}

pub(super) async fn list(State(s): State<AppState>, request: Request<Body>) -> Response {
    if request.method() != Method::GET {
        return wrong_method(request.headers(), "GET");
    }
    let id = correlation(request.headers());
    let auth = match bearer(request.headers()) {
        Ok(auth) => auth.to_owned(),
        Err(fault) => return authorization_problem(id, fault),
    };
    let store = s.store.clone();
    let org = match background(move || store.public_configuration_org(&auth)).await {
        Ok(org) => org,
        Err(fault) => return authorization_problem(id, fault),
    };
    if request.uri().query().is_some_and(|value| value.len() > 256) {
        return list_query_problem(id);
    }
    let Query(query) = match Query::<ListQuery>::try_from_uri(request.uri()) {
        Ok(query) => query,
        _ => return list_query_problem(id),
    };
    let limit = query.limit.unwrap_or(DEFAULT_PAGE);
    if !(1..=MAX_PAGE).contains(&limit)
        || query
            .after
            .as_deref()
            .is_some_and(|after| !valid_slug(after))
    {
        return list_query_problem(id);
    }
    let after = query.after.unwrap_or_default();
    let mut triggers =
        match background(move || s.store.public_list_triggers(&org, &after, limit + 1)).await {
            Ok(triggers) => triggers,
            Err(_) => {
                return problem(
                    id,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "infrastructure_unavailable",
                    "Service unavailable",
                    "The operation could not reach durable storage. Retry the request later.",
                    None,
                );
            }
        };
    let link = if triggers.len() > limit as usize {
        triggers.pop();
        let after = &triggers.last().expect("nonempty page").name;
        HeaderValue::from_str(&format!(
            "</api/v1/triggers?limit={limit}&after={after}>; rel=\"next\""
        ))
        .ok()
    } else {
        None
    };
    let mut response = correlated(id, Json(json!({"triggers":triggers})).into_response());
    if let Some(link) = link {
        response.headers_mut().insert(header::LINK, link);
    }
    response
}

fn list_query_problem(id: HeaderValue) -> Response {
    problem(
        id,
        StatusCode::BAD_REQUEST,
        "invalid_request",
        "Invalid request",
        "The query may contain only limit (1 to 50) and after (a trigger name).",
        None,
    )
}

pub(super) async fn validate(
    State(s): State<AppState>,
    Extension(native): Extension<NativeIngress>,
    request: Request<Body>,
) -> Response {
    let (parts, body) = request.into_parts();
    let id = correlation(&parts.headers);
    let auth = match bearer(&parts.headers) {
        Ok(auth) => auth.to_owned(),
        Err(fault) => return authorization_problem(id, fault),
    };
    // Unlike the original organization URL, this endpoint obtains scope only
    // from the organization key. Bootstrap and worker keys are not accepted.
    let org = match background(move || s.store.public_configuration_org(&auth)).await {
        Ok(org) => org,
        Err(fault) => return authorization_problem(id, fault),
    };
    let json_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
        });
    if !json_type {
        return invalid_json(id);
    }
    let body = match to_bytes(body, MAX_REQUEST).await {
        Ok(body) => body,
        Err(_) => {
            return problem(
                id,
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_request",
                "Request too large",
                "The JSON request is limited to 256 KiB.",
                None,
            );
        }
    };
    let raw: Value = match serde_json::from_slice(&body) {
        Ok(raw) => raw,
        Err(_) => return invalid_json(id),
    };
    if !raw["yaml"].is_string() {
        return invalid_request(id, json!(["yaml"]), "Provide the trigger YAML as a string.");
    }
    // Deserialize the original bytes to reject repeated keys as well as unknown ones.
    let input: Input = match serde_json::from_slice(&body) {
        Ok(input) => input,
        Err(_) => return invalid_request(id, json!([]), "Only one yaml field is allowed."),
    };
    if input.yaml.is_empty() {
        return invalid_request(id, json!(["yaml"]), "The trigger YAML must not be empty.");
    }

    let result =
        background(move || Trigger::parse_document(&input.yaml, None).map_err(Fault::Invalid))
            .await;
    match result {
        Ok(trigger) => {
            let issues = connection_issues(&trigger, &org, &native, s.integration.as_ref());
            if issues.is_empty() {
                correlated(
                    id,
                    Json(json!({"name":trigger.name,"valid":true})).into_response(),
                )
            } else {
                invalid_trigger(id, json!(issues))
            }
        }
        Err(Fault::Invalid(reason)) => {
            let message = reason.chars().take(512).collect::<String>();
            invalid_trigger(id, json!([{"path":[],"message":message}]))
        }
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

fn invalid_trigger(id: HeaderValue, issues: Value) -> Response {
    problem(
        id,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_trigger",
        "Invalid trigger",
        "Correct the self-contained trigger YAML.",
        Some(issues),
    )
}

fn connection_issues(
    trigger: &Trigger,
    org: &str,
    native: &NativeIngress,
    github: Option<&super::GitHubIngress>,
) -> Vec<Value> {
    trigger.on.iter().filter_map(|(event, rule)| {
        let connection = rule.connection.as_deref()?;
        let provider = event.split_once('.')?.0;
        let matches = match provider {
            "github" => github.is_some_and(|ep| ep.org == org && ep.connection == connection),
            "slack" | "linear" | "discord" => native.has_connection(org, provider, connection),
            _ => return None,
        };
        (!matches).then(|| json!({
            "path":["on", event, "connection"],
            "message":"No native connection with that name is configured for this event and organization.",
        }))
    }).collect()
}
