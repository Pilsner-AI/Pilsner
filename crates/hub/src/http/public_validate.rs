use super::{AppState, background, bearer};
use crate::store::PublicScope;
use crate::{
    ingress::NativeIngress,
    model::{Trigger, valid_slug},
    project_grants::ProjectGrants,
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

pub(super) fn correlation(headers: &HeaderMap) -> HeaderValue {
    headers
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .and_then(|value| HeaderValue::from_str(value).ok())
        .unwrap_or_else(|| HeaderValue::from_str(&uuid::Uuid::new_v4().to_string()).unwrap())
}

pub(super) fn correlated(id: HeaderValue, mut response: Response) -> Response {
    response.headers_mut().insert("x-request-id", id);
    response
}

pub(super) fn problem(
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

pub(super) fn authorization_problem_for(id: HeaderValue, fault: Fault, scope: &str) -> Response {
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
            &format!("This operation requires the Pilsner {scope} scope."),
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

pub(super) fn invalid_json(id: HeaderValue) -> Response {
    problem(
        id,
        StatusCode::BAD_REQUEST,
        "invalid_json",
        "Invalid JSON",
        "Send a JSON request body using Content-Type: application/json.",
        None,
    )
}

pub(super) fn invalid_request(id: HeaderValue, path: Value, message: &str) -> Response {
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

pub(super) async fn list(
    State(s): State<AppState>,
    Extension(grants): Extension<ProjectGrants>,
    request: Request<Body>,
) -> Response {
    if request.method() != Method::GET {
        return wrong_method(request.headers(), "GET");
    }
    let scope = PublicScope::Validate;
    let id = correlation(request.headers());
    let auth = match bearer(request.headers()) {
        Ok(auth) => auth.to_owned(),
        Err(fault) => return authorization_problem_for(id, fault, scope.name()),
    };
    let store = s.store.clone();
    let org = match background(move || store.public_org(&auth, scope)).await {
        Ok(org) => org,
        Err(fault) => return authorization_problem_for(id, fault, scope.name()),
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
    let mut projects = request
        .headers()
        .get_all("x-pilsner-project-workflows")
        .iter();
    let project = match (projects.next(), projects.next()) {
        (None, _) => None,
        (Some(value), None) => {
            let Some(slug) = value.to_str().ok().filter(|slug| valid_slug(slug)) else {
                return project_header_problem(id);
            };
            query.after.is_none().then(|| slug.to_owned())
        }
        _ => return project_header_problem(id),
    };
    let after = query.after.unwrap_or_default();
    // Keep the upstream listing shape for clients that do not request revision pins.
    let revisions = request
        .headers()
        .get("x-pilsner-trigger-revisions")
        .is_some_and(|v| v == "1");
    let (mut triggers, workflows) = match background(move || {
        let triggers = s
            .store
            .public_list_triggers(&org, &after, limit + 1, revisions)?;
        let workflows = project
            .map(|slug| s.store.project_workflows(&org, &slug, &grants))
            .transpose()?;
        Ok((triggers, workflows))
    })
    .await
    {
        Ok(listing) => listing,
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
    let mut payload = json!({"triggers":triggers});
    if let Some(workflows) = workflows {
        payload["projectWorkflows"] = json!(workflows);
    }
    let mut response = correlated(id, Json(payload).into_response());
    if let Some(link) = link {
        response.headers_mut().insert(header::LINK, link);
    }
    response
}

fn project_header_problem(id: HeaderValue) -> Response {
    problem(
        id,
        StatusCode::BAD_REQUEST,
        "invalid_request",
        "Invalid request",
        "Use one project slug in X-Pilsner-Project-Workflows.",
        None,
    )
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
    write_or_validate(s, native, request, false).await
}

pub(super) async fn install(
    State(s): State<AppState>,
    Extension(native): Extension<NativeIngress>,
    request: Request<Body>,
) -> Response {
    write_or_validate(s, native, request, true).await
}

async fn write_or_validate(
    s: AppState,
    native: NativeIngress,
    request: Request<Body>,
    install: bool,
) -> Response {
    let scope = PublicScope::configuration(install);
    let (parts, body) = request.into_parts();
    let id = correlation(&parts.headers);
    let auth = match bearer(&parts.headers) {
        Ok(auth) => auth.to_owned(),
        Err(fault) => return authorization_problem_for(id, fault, scope.name()),
    };
    // Unlike the original organization URL, this endpoint obtains scope only
    // from the organization key. Bootstrap and worker keys are not accepted.
    let store = s.store.clone();
    let credential = auth.clone();
    let org = match background(move || store.public_org(&credential, scope)).await {
        Ok(org) => org,
        Err(fault) => return authorization_problem_for(id, fault, scope.name()),
    };
    let expected = if install {
        match install_precondition(&parts.headers) {
            Ok(expected) => expected,
            Err(()) => {
                return problem(
                    id,
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "Invalid request",
                    "If-Match must contain one nonnegative trigger revision.",
                    None,
                );
            }
        }
    } else {
        None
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

    let result = background(move || {
        let trigger = Trigger::parse_document(&input.yaml, None).map_err(Fault::Invalid)?;
        let issues = connection_issues(&trigger, &org, &native, s.integration.as_ref());
        if !issues.is_empty() {
            return Ok(Err(json!(issues)));
        }
        if let Some(issue) = s.store.trigger_launch_validation(&org, &trigger)? {
            let path = issue.path();
            let mut segments = vec!["run"];
            segments.extend(path.split('.'));
            return Ok(Err(json!([{"path":segments,"message":issue.message}])));
        }
        if !install {
            return Ok(Ok(json!({"name":trigger.name,"valid":true})));
        }
        let row = s
            .store
            .public_install_trigger(&org, &auth, trigger, &input.yaml, expected)?;
        Ok(Ok(serde_json::to_value(row)?))
    })
    .await;
    match result {
        Ok(Ok(body)) => correlated(
            id,
            (
                if install {
                    StatusCode::CREATED
                } else {
                    StatusCode::OK
                },
                Json(body),
            )
                .into_response(),
        ),
        Ok(Err(issues)) => invalid_trigger(id, issues, install),
        Err(Fault::Invalid(reason)) => {
            let message = reason.chars().take(512).collect::<String>();
            invalid_trigger(id, json!([{"path":[],"message":message}]), install)
        }
        Err(fault @ (Fault::Unauthorized | Fault::Forbidden)) => {
            authorization_problem_for(id, fault, scope.name())
        }
        Err(Fault::Conflict(_)) if install => problem(
            id,
            StatusCode::CONFLICT,
            "trigger_conflict",
            "Trigger revision conflict",
            "The trigger revision changed. Check the current trigger and try again.",
            None,
        ),
        Err(Fault::Sql(_) | Fault::Internal) if install => problem(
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

fn install_precondition(headers: &HeaderMap) -> Result<Option<i64>, ()> {
    let all = headers.get_all(header::IF_MATCH);
    let mut values = all.iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    let value = value.to_str().map_err(|_| ())?.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(value);
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    value.parse().map(Some).map_err(|_| ())
}

fn invalid_trigger(id: HeaderValue, issues: Value, install: bool) -> Response {
    problem(
        id,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_trigger",
        "Invalid trigger",
        if install {
            "Correct the self-contained trigger YAML and submit it again."
        } else {
            "Correct the self-contained trigger YAML."
        },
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
            "slack" | "linear" | "discord" | "telegram" | "whatsapp" | "signal" => native.has_connection(org, provider, connection),
            _ => return None,
        };
        (!matches).then(|| json!({
            "path":["on", event, "connection"],
            "message":"No native connection with that name is configured for this event and organization.",
        }))
    }).collect()
}
