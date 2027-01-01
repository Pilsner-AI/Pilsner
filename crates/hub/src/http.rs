use crate::{
    catalog::IntegrationCatalog,
    ingress::{NativeIngress, parse_hex},
    model::{Event, Trigger},
    project_grants::ProjectGrants,
    schedule_presets::{PresetInput, preview},
    store::{self, Fault, Report, Store},
};
use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

mod attachments;
mod cli_login;
mod execution_mcp;
mod execution_mcp_chat;
pub use cli_login::LoginOrigin;
mod public_configuration;
mod public_enrollment;
mod public_manual;
mod public_resources;
mod public_validate;
mod public_webhook;
mod roam_collaboration;
mod swarm_research;
mod trigger_agent_editor;
mod trigger_form;
mod worker_permissions;

#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub integration: Option<GitHubIngress>,
}

#[derive(Clone)]
pub struct GitHubIngress {
    pub org: String,
    pub connection: String,
    pub secret: Vec<u8>,
}

pub fn router(state: AppState) -> Router {
    router_with_integrations(state, NativeIngress::default())
}

pub fn router_with_integrations(state: AppState, native: NativeIngress) -> Router {
    router_with_project_grants(state, native, ProjectGrants::default())
}

pub fn router_with_project_grants(
    state: AppState,
    native: NativeIngress,
    grants: ProjectGrants,
) -> Router {
    router_with_catalog(state, native, grants, IntegrationCatalog::default())
}

pub fn router_with_catalog(
    state: AppState,
    native: NativeIngress,
    grants: ProjectGrants,
    catalog: IntegrationCatalog,
) -> Router {
    let routes = Router::new()
        .merge(cli_login::routes())
        .route("/", get(home))
        .route("/hub.css", get(stylesheet))
        .route("/hub.js", get(script))
        .route("/healthz", get(|| async { Json(json!({"status":"ok"})) }))
        .route(
            "/api/v1/projects",
            get(public_configuration::projects).fallback(public_validate::list_method_not_allowed),
        )
        .route(
            "/api/v1/configuration-resources",
            get(public_resources::configuration).fallback(public_validate::list_method_not_allowed),
        )
        .route(
            "/api/v1/setup-resources",
            get(public_resources::setup).fallback(public_validate::list_method_not_allowed),
        )
        .route(
            "/api/v1/triggers",
            get(public_validate::list).fallback(public_validate::list_method_not_allowed),
        )
        .route(
            "/api/v1/triggers/validate",
            post(public_validate::validate).fallback(public_validate::method_not_allowed),
        )
        .route(
            "/api/v1/triggers/install",
            post(public_validate::install).fallback(public_validate::method_not_allowed),
        )
        .route(
            "/api/v1/triggers/webhook-secret",
            post(public_webhook::rotate).fallback(public_validate::method_not_allowed),
        )
        .route(
            "/api/v1/manual-runs",
            post(public_manual::dispatch).fallback(public_validate::method_not_allowed),
        )
        .route(
            "/api/v1/configurations/validate",
            post(public_configuration::validate).fallback(public_validate::method_not_allowed),
        )
        .route(
            "/api/v1/configurations/install",
            post(public_configuration::install).fallback(public_validate::method_not_allowed),
        )
        .route(
            "/api/v1/daemons/enrollment-tokens",
            post(public_enrollment::issue).fallback(public_validate::method_not_allowed),
        )
        .route("/v1/organizations", post(create_org))
        .route("/v1/organizations/{org}/keys", post(issue_key))
        .route("/v1/organizations/{org}/keys/{id}", delete(revoke_key))
        .route("/v1/organizations/{org}/workers", post(enroll_worker))
        .route(
            "/v1/organizations/{org}/workspaces/{workspace}/collaboration/members",
            get(roam_collaboration::list),
        )
        .route(
            "/v1/organizations/{org}/workspaces/{workspace}/collaboration/members/{subject}",
            axum::routing::put(roam_collaboration::upsert).delete(roam_collaboration::revoke),
        )
        .route(
            "/v1/organizations/{org}/workers/{id}",
            delete(revoke_worker),
        )
        .route("/v1/organizations/{org}/triggers", get(triggers))
        .route(
            "/v1/organizations/{org}/direct-connections",
            get(direct_connections),
        )
        .route(
            "/v1/organizations/{org}/trigger-agent-draft",
            post(trigger_agent_editor::edit),
        )
        .route(
            "/v1/organizations/{org}/trigger-form",
            post(trigger_form::edit),
        )
        .route(
            "/v1/organizations/{org}/trigger-launch-choices/{workspace}",
            get(trigger_launch_choices),
        )
        .route(
            "/v1/organizations/{org}/schedule-presets/preview",
            post(preview_schedule_preset),
        )
        .route(
            "/v1/organizations/{org}/triggers/{name}",
            axum::routing::put(save_trigger),
        )
        .route(
            "/v1/organizations/{org}/triggers/{name}/validate",
            post(validate_trigger),
        )
        .route(
            "/v1/organizations/{org}/triggers/{name}/schedule",
            get(saved_schedule),
        )
        .route(
            "/v1/organizations/{org}/triggers/{name}/dispatch",
            post(manual_dispatch),
        )
        .route(
            "/v1/organizations/{org}/triggers/{name}/swarm-offer",
            post(swarm_research::issue).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/v1/organizations/{org}/triggers/{name}/swarm-offer/cancel",
            post(swarm_research::cancel).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/v1/workers/{id}/runs/{run}/claim-swarm",
            post(swarm_research::claim).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/v1/organizations/{org}/triggers/{name}/webhook",
            post(rotate_webhook),
        )
        .route("/v1/organizations/{org}/events", post(provider_event))
        .route("/v1/organizations/{org}/activity", get(activity))
        .route(
            "/v1/organizations/{org}/activity/runs/{run}",
            get(activity_run),
        )
        .route(
            "/v1/organizations/{org}/activity/runs/{run}/reply-reconciliation",
            post(reconcile_reply).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/v1/organizations/{org}/activity/runs/{run}/outcome-reconciliation",
            post(reconcile_outcome).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/v1/organizations/{org}/activity/runs/{run}/notice-reconciliation",
            post(reconcile_notice).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/v1/organizations/{org}/activity/unmatched/{receipt}",
            get(unmatched_event),
        )
        .route(
            "/v1/organizations/{org}/activity/unmatched/{receipt}/replay",
            post(replay_event),
        )
        .route(
            "/v1/workers/enroll",
            post(public_enrollment::redeem).fallback(public_validate::method_not_allowed),
        )
        .route(
            "/v1/workers/{id}",
            get(worker_inspect).delete(worker_revoke),
        )
        .route(
            "/v1/workers/{id}/permissions",
            axum::routing::put(worker_permissions::update),
        )
        .route("/v1/workers/{id}/claim", post(worker_claim))
        .route("/v1/workers/{id}/claim-experiment", post(worker_claim))
        .route(
            "/v1/workers/{id}/scheduled-outcomes",
            get(worker_pending_outcomes),
        )
        .route(
            "/v1/workers/{id}/runs/{run}/outcome",
            post(worker_workflow_outcome).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/v1/workers/{id}/runs/{run}/notice",
            post(worker_workflow_notice).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/v1/workers/{id}/review-swarm-schedule",
            post(worker_review_swarm_schedule).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/v1/workers/{id}/claim-swarm-schedule",
            post(worker_claim_swarm_schedule).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/v1/workers/{id}/runs/{run}/recover-swarm-schedule",
            post(worker_recover_swarm_schedule).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/v1/workers/{id}/runs/{run}/swarm-schedule-binding",
            post(worker_swarm_schedule_binding).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/v1/workers/{id}/launch-catalog",
            post(launch_catalog).layer(DefaultBodyLimit::max(256 * 1024)),
        )
        .route(
            "/v1/workers/{id}/launch-contract",
            post(launch_contract).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route("/v1/workers/{id}/runs/{run}", post(worker_report))
        .route("/v1/workers/{id}/runs/{run}/steer", post(worker_steer))
        .route(
            "/v1/workers/{id}/runs/{run}/steering-finished",
            post(worker_steering_finished),
        )
        .route(
            "/v1/workers/{id}/runs/{run}/binding",
            post(worker_execution_binding),
        )
        .route(
            "/v1/workers/{id}/runs/{run}/experiment-binding",
            post(worker_experiment_binding).layer(DefaultBodyLimit::max(1024)),
        )
        .route("/agent-executions/{id}/mcp", post(execution_mcp::handle))
        .route(
            "/trigger-sessions/{id}/mcp",
            post(execution_mcp::handle_trigger),
        )
        .route(
            "/agent-sessions/{id}/mcp",
            post(execution_mcp::handle_session),
        )
        .route(
            "/agent-executions/{id}/attachments/{attachment}",
            get(attachments::handle),
        )
        .route("/hooks/{org}/{name}", post(webhook))
        .route("/integrations/github/events", post(github_event));
    native
        .route(routes)
        .layer(Extension(catalog))
        .layer(Extension(grants))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(middleware::from_fn(response_headers))
        .with_state(state)
}

async fn response_headers(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"));
    response
}

impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_input"),
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            Self::RateLimit => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            _ => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        };
        let mut response =
            (status, Json(json!({"code":code,"error":self.to_string()}))).into_response();
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        }
        response
    }
}

pub(crate) async fn background<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    static DATABASE_WORK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(32);
    let permit = DATABASE_WORK.acquire().await.map_err(|_| Fault::Internal)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        job()
    })
    .await
    .map_err(|_| Fault::Internal)?
}

fn bearer(headers: &HeaderMap) -> Result<&str, Fault> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or(Fault::Unauthorized)?;
    let (kind, token) = raw.split_once(' ').ok_or(Fault::Unauthorized)?;
    if kind.eq_ignore_ascii_case("bearer") && !token.is_empty() && token.len() <= 1024 {
        Ok(token)
    } else {
        Err(Fault::Unauthorized)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OrgInput {
    id: String,
    title: String,
}
async fn create_org(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(input): Json<OrgInput>,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store.require_admin(bearer(&h)?)?;
        s.store.create_org(&input.id, &input.title)?;
        Ok(StatusCode::CREATED)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopesInput {
    scopes: Vec<String>,
}
async fn issue_key(
    State(s): State<AppState>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(input): Json<ScopesInput>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require_admin(bearer(&h)?)?;
        Ok((
            StatusCode::CREATED,
            Json(s.store.issue_key(&org, input.scopes)?),
        ))
    })
    .await
}
async fn revoke_key(
    State(s): State<AppState>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store.require_admin(bearer(&h)?)?;
        s.store.revoke_key(&org, &id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerInput {
    name: String,
    workspaces: BTreeSet<String>,
}
async fn enroll_worker(
    State(s): State<AppState>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(input): Json<WorkerInput>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "workers")?;
        Ok((
            StatusCode::CREATED,
            Json(s.store.enroll(&org, &input.name, input.workspaces)?),
        ))
    })
    .await
}
async fn revoke_worker(
    State(s): State<AppState>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "workers")?;
        s.store.revoke_worker(&org, &id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn triggers(
    State(s): State<AppState>,
    Path(org): Path<String>,
    h: HeaderMap,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "configure")?;
        Ok(Json(s.store.list_triggers(&org)?))
    })
    .await
}

async fn direct_connections(
    State(s): State<AppState>,
    Extension(native): Extension<NativeIngress>,
    Path(org): Path<String>,
    h: HeaderMap,
) -> Result<Json<Value>, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "configure")?;
        Ok(Json(json!(native.direct_connections(&org))))
    })
    .await
}

async fn save_trigger(
    State(s): State<AppState>,
    Extension(native): Extension<NativeIngress>,
    Path((org, name)): Path<(String, String)>,
    h: HeaderMap,
    body: String,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "configure")?;
        native.check_direct_connections(
            &org,
            &Trigger::parse(&name, &body).map_err(Fault::Invalid)?,
        )?;
        let expected = h
            .get(header::IF_MATCH)
            .map(|v| {
                v.to_str()
                    .ok()
                    .and_then(|s| s.trim_matches('"').parse::<i64>().ok())
                    .filter(|v| *v >= 0)
                    .ok_or_else(|| Fault::Invalid("If-Match must be a trigger revision".into()))
            })
            .transpose()?;
        Ok(Json(
            s.store
                .save_dashboard_trigger(&org, &name, &body, expected)?,
        ))
    })
    .await
}

async fn validate_trigger(
    State(s): State<AppState>,
    Extension(native): Extension<NativeIngress>,
    Path((org, name)): Path<(String, String)>,
    h: HeaderMap,
    body: String,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "configure")?;
        let trigger = Trigger::parse(&name, &body).map_err(Fault::Invalid)?;
        native.check_direct_connections(&org, &trigger)?;
        s.store.validate_swarm_worker(&org, &trigger)?;
        if let Some(issue) = s.store.trigger_launch_validation(&org, &trigger)? {
            return Err(Fault::Invalid(format!(
                "run.{}: {}",
                issue.path(),
                issue.message
            )));
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn saved_schedule(
    State(s): State<AppState>,
    Path((org, name)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "configure")?;
        s.store.saved_schedule(&org, &name).map(Json)
    })
    .await
}

async fn preview_schedule_preset(
    State(s): State<AppState>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(input): Json<PresetInput>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "configure")?;
        preview(input, store::now_ms())
            .map(Json)
            .map_err(Fault::Invalid)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dispatch {
    delivery_key: String,
    reviewed_research: Option<store::ReviewedResearch>,
    reviewed_swarm: Option<store::swarm_schedule::ReviewedSwarm>,
    actor: Option<String>,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    inputs: BTreeMap<String, Value>,
}

async fn manual_dispatch(
    State(s): State<AppState>,
    Path((org, name)): Path<(String, String)>,
    h: HeaderMap,
    Json(input): Json<Dispatch>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "dispatch")?;
        if let Some(review) = input.reviewed_swarm {
            if input.reviewed_research.is_some()
                || input.actor.is_some()
                || !input.prompt.is_empty()
                || !input.inputs.is_empty()
            {
                return Err(Fault::Invalid(
                    "Swarm dispatch accepts only the reviewed target".into(),
                ));
            }
            return Ok((
                StatusCode::ACCEPTED,
                Json(
                    s.store
                        .dispatch_swarm(&org, &name, &input.delivery_key, review)?,
                ),
            ));
        }
        if let Some(review) = input.reviewed_research {
            if input.actor.is_some() || !input.prompt.is_empty() || !input.inputs.is_empty() {
                return Err(Fault::Invalid(
                    "Research dispatch accepts only the reviewed target".into(),
                ));
            }
            return Ok((
                StatusCode::ACCEPTED,
                Json(
                    s.store
                        .dispatch_research(&org, &name, &input.delivery_key, review)?,
                ),
            ));
        }
        let source = Event::manual(input.actor, input.prompt, input.inputs);
        Ok((
            StatusCode::ACCEPTED,
            Json(
                s.store
                    .ingest(&org, Some(&name), &input.delivery_key, source)?,
            ),
        ))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delivery {
    delivery_key: String,
    event: Event,
}

async fn provider_event(
    State(s): State<AppState>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(input): Json<Delivery>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "dispatch")?;
        if !store::provider_source(&input.event.source) {
            return Err(Fault::Invalid(
                "provider events must be GitHub, Linear, Slack, or Discord".into(),
            ));
        }
        Ok((
            StatusCode::ACCEPTED,
            Json(
                s.store
                    .ingest(&org, None, &input.delivery_key, input.event)?,
            ),
        ))
    })
    .await
}

async fn rotate_webhook(
    State(s): State<AppState>,
    Path((org, name)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "configure")?;
        let mut matches = h.get_all(header::IF_MATCH).iter();
        let expected = matches
            .next()
            .map(|raw| {
                raw.to_str()
                    .ok()
                    .and_then(|value| value.trim_matches('"').parse::<i64>().ok())
                    .filter(|revision| *revision > 0)
                    .ok_or_else(|| Fault::Invalid("If-Match must be a trigger revision".into()))
            })
            .transpose()?;
        if matches.next().is_some() {
            return Err(Fault::Invalid("Supply one trigger revision".into()));
        }
        let key = s.store.rotate_webhook_at(&org, &name, expected)?;
        Ok(Json(
            json!({"path":format!("/hooks/{org}/{name}"),"secret":key}),
        ))
    })
    .await
}

async fn webhook(
    State(s): State<AppState>,
    Path((org, name)): Path<(String, String)>,
    h: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        let auth = bearer(&h)?;
        if body.len() > 32 * 1024 {
            return Ok((
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({"code":"body_too_large"})),
            )
                .into_response());
        }
        let body = std::str::from_utf8(&body)
            .map_err(|_| Fault::Invalid("webhook must be UTF-8".into()))?;
        if body.contains('\0') {
            return Err(Fault::Invalid("webhook cannot contain NUL".into()));
        }
        let content_type = h
            .get(header::CONTENT_TYPE)
            .map(|v| {
                v.to_str()
                    .map_err(|_| Fault::Invalid("invalid Content-Type".into()))
            })
            .transpose()?
            .unwrap_or("text/plain");
        let media = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if (media == "application/json" || media.ends_with("+json"))
            && serde_json::from_str::<Value>(body).is_err()
        {
            return Err(Fault::Invalid("invalid JSON webhook body".into()));
        }
        let generated = uuid::Uuid::new_v4().to_string();
        let delivery = h
            .get("idempotency-key")
            .map(|v| {
                v.to_str()
                    .map_err(|_| Fault::Invalid("invalid idempotency key".into()))
            })
            .transpose()?
            .unwrap_or(&generated);
        let event = Event {
            source: "webhook.received".into(),
            connection: None,
            actor: None,
            github_association: None,
            linear_scope: None,
            chat: None,
            resource: None,
            channel: None,
            label: None,
            labels: BTreeSet::new(),
            body: body.into(),
            inputs: BTreeMap::new(),
            context: Some(json!({"webhook":{"contentType":content_type}})),
        };
        Ok((
            StatusCode::ACCEPTED,
            Json(s.store.webhook(&org, &name, auth, delivery, event)?),
        )
            .into_response())
    })
    .await
}

#[derive(Deserialize, Default)]
struct ActivityQuery {
    limit: Option<i64>,
    offset: Option<i64>,
    status: Option<String>,
    #[serde(default)]
    summary: bool,
    view: Option<store::activity::View>,
    cursor: Option<String>,
    provider: Option<String>,
    range: Option<String>,
    trigger: Option<String>,
    project: Option<String>,
    needs_attention: Option<bool>,
    reason: Option<String>,
    daemon: Option<String>,
    worker: Option<String>,
    q: Option<String>,
    sort: Option<store::activity::Sort>,
    dir: Option<store::activity::Direction>,
}
async fn activity(
    State(s): State<AppState>,
    Path(org): Path<String>,
    h: HeaderMap,
    Query(query): Query<ActivityQuery>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&h)?, "activity")?;
        let limit = query.limit.unwrap_or(25).clamp(1, 100);
        if query.needs_attention.is_some()
            && !matches!(query.view, Some(store::activity::View::Runs))
        {
            return Err(Fault::Invalid(
                "Needs attention filtering requires view=runs.".into(),
            ));
        }
        if let Some(view) = query.view {
            if query.offset.is_some() {
                return Err(Fault::Invalid(
                    "Use a cursor rather than an offset for an activity view.".into(),
                ));
            }
            let window = store::activity::Window::paged(
                limit,
                query.cursor.as_deref(),
                query.provider.as_deref(),
                query.range.as_deref(),
                query.q.as_deref(),
                store::activity::Order(
                    query.sort.unwrap_or_default(),
                    query.dir.unwrap_or_default(),
                ),
            )?;
            let filters = store::activity::Filters {
                statuses: store::activity::statuses(query.status.as_deref())?,
                trigger: query.trigger.as_deref(),
                project: query.project.as_deref(),
                needs_attention: query.needs_attention.unwrap_or_default(),
                reason: query.reason.as_deref(),
                daemon: query.daemon.as_deref(),
                worker: query.worker.as_deref(),
            };
            return Ok(Json(serde_json::to_value(
                s.store.activity_page(&org, view, window, filters)?,
            )?));
        }
        if query.project.is_some() {
            return Err(Fault::Invalid(
                "Project filtering requires view=runs.".into(),
            ));
        }
        Ok(Json(
            s.store
                .activity_view(
                    &org,
                    limit,
                    query.offset.unwrap_or(0).max(0),
                    query.status.as_deref(),
                    query.summary,
                )
                .and_then(|activity| Ok(serde_json::to_value(activity)?))?,
        ))
    })
    .await
}

async fn activity_run(
    State(s): State<AppState>,
    Path((org, run)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<impl IntoResponse, Fault> {
    background(move || Ok(Json(s.store.activity_run(&org, bearer(&h)?, &run)?))).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReconcileReply {
    action: store::ReplyReconciliation,
    expected_attempts: i64,
}

async fn reconcile_reply(
    State(s): State<AppState>,
    Path((org, run)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<ReconcileReply>,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store.reconcile_reply(
            &org,
            bearer(&headers)?,
            &run,
            input.expected_attempts,
            input.action,
            store::now_ms(),
        )?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn reconcile_outcome(
    State(s): State<AppState>,
    Path((org, run)): Path<(String, Uuid)>,
    headers: HeaderMap,
    Json(input): Json<store::workflow_outcomes::ReconcileOutcome>,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store
            .reconcile_workflow_outcome(&org, bearer(&headers)?, run, input, store::now_ms())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn reconcile_notice(
    State(s): State<AppState>,
    Path((org, run)): Path<(String, Uuid)>,
    headers: HeaderMap,
    Json(input): Json<store::workflow_notices::ReconcileNotice>,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store
            .reconcile_workflow_notice(&org, bearer(&headers)?, run, input, store::now_ms())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn unmatched_event(
    State(s): State<AppState>,
    Path((org, receipt)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        Ok(Json(s.store.unmatched_event(
            &org,
            bearer(&h)?,
            &receipt,
        )?))
    })
    .await
}

async fn replay_event(
    State(s): State<AppState>,
    Path((org, receipt)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        let replay = s.store.replay_event(&org, bearer(&h)?, &receipt)?;
        Ok((
            if replay.duplicate {
                StatusCode::OK
            } else {
                StatusCode::ACCEPTED
            },
            Json(replay),
        ))
    })
    .await
}

async fn worker_inspect(
    State(s): State<AppState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Result<impl IntoResponse, Fault> {
    background(move || Ok(Json(s.store.inspect_worker(&id, bearer(&h)?)?))).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutcomePage {
    after: Option<Uuid>,
}

async fn worker_pending_outcomes(
    State(s): State<AppState>,
    Path(worker): Path<String>,
    h: HeaderMap,
    Query(page): Query<OutcomePage>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        Ok(Json(s.store.pending_workflow_outcomes(
            &worker,
            bearer(&h)?,
            page.after,
            store::now_ms(),
        )?))
    })
    .await
}

async fn worker_workflow_outcome(
    State(s): State<AppState>,
    Path((worker, run)): Path<(String, Uuid)>,
    h: HeaderMap,
    Json(report): Json<pilsner_domain::hub_outcome::OutcomeReport>,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store
            .record_workflow_outcome(&worker, bearer(&h)?, run, report, store::now_ms())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn worker_revoke(
    State(s): State<AppState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store.revoke_self(&id, bearer(&h)?)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn worker_workflow_notice(
    State(s): State<AppState>,
    Path((worker, run)): Path<(String, Uuid)>,
    headers: HeaderMap,
    Json(report): Json<pilsner_domain::hub_outcome::NoticeReport>,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store
            .record_workflow_notice(&worker, bearer(&headers)?, run, report, store::now_ms())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn launch_contract(
    State(s): State<AppState>,
    Path(worker): Path<String>,
    headers: HeaderMap,
    Json(report): Json<Vec<store::launch_contract::WorkspaceContract>>,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store
            .publish_launch_contract(&worker, bearer(&headers)?, report, store::now_ms())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn launch_catalog(
    State(s): State<AppState>,
    Path(worker): Path<String>,
    headers: HeaderMap,
    Json(entries): Json<Vec<store::launch_catalog::WorkspaceCatalog>>,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store
            .publish_launch_catalog(&worker, bearer(&headers)?, entries, store::now_ms())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn trigger_launch_choices(
    State(s): State<AppState>,
    Path((org, workspace)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&headers)?, "configure")?;
        Ok(Json(s.store.trigger_launch_selection(&org, &workspace)?))
    })
    .await
}

async fn worker_claim(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Extension(grants): Extension<ProjectGrants>,
    origin: Option<Extension<LoginOrigin>>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    h: HeaderMap,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        let experiment_only = uri.path().ends_with("/claim-experiment");
        let verified = h
            .get("x-pilsner-project-binding")
            .is_some_and(|value| value == "1");
        let opted_in = |name: &str| {
            let mut values = h.get_all(name).iter();
            values.next().is_some_and(|value| value == "1") && values.next().is_none()
        };
        let experiment_schedules = {
            let mut values = h.get_all("x-pilsner-experiment-schedules").iter();
            let value = values.next().and_then(|value| value.to_str().ok());
            if values.next().is_some() {
                return Err(Fault::Invalid(
                    "expected one experiment schedules header".into(),
                ));
            }
            value
                .map(|value| value.split(',').map(str::to_owned).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        if experiment_schedules.len() > 32
            || experiment_schedules
                .iter()
                .any(|id| !pilsner_domain::experiment::HubExperimentSchedule::valid_schedule_id(id))
        {
            return Err(Fault::Invalid("invalid experiment schedules header".into()));
        }
        let execution_mcp = opted_in("x-pilsner-execution-mcp");
        let session_mcp = opted_in("x-pilsner-session-mcp");
        let mut job = s.store.claim_job(
            &id,
            bearer(&h)?,
            store::now_ms(),
            verified.then_some(&grants),
            store::ClaimFeatures {
                idle: h.get("x-pilsner-agent-idle").is_some_and(|v| v == "1"),
                output: h.get("x-pilsner-step-output").is_some_and(|v| v == "1"),
                execution_mcp,
                session_mcp,
                experiment_schedules,
                experiment_only,
                trigger_mcp: opted_in("x-pilsner-trigger-mcp"),
                implicit_replies: opted_in("x-pilsner-trigger-mcp")
                    && opted_in("x-pilsner-trigger-implicit-replies"),
            },
        )?;
        if let (Some(job), Some(origin)) = (&mut job, origin.and_then(|origin| origin.0.into_url()))
        {
            for file in &mut job.attachments {
                file.url.insert_str(0, &origin);
            }
        }
        Ok(Json(json!({"job":job})))
    })
    .await
}
async fn worker_review_swarm_schedule(
    State(s): State<AppState>,
    Path(worker): Path<String>,
    h: HeaderMap,
    Json(input): Json<store::swarm_schedule::Claim>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store
            .review_swarm_schedule(&worker, bearer(&h)?, &input)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn worker_claim_swarm_schedule(
    State(s): State<AppState>,
    Path(worker): Path<String>,
    h: HeaderMap,
    Json(input): Json<store::swarm_schedule::Claim>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        let job = s
            .store
            .claim_swarm_schedule(&worker, bearer(&h)?, input, store::now_ms())?;
        Ok(Json(json!({"job":job})))
    })
    .await
}

async fn worker_recover_swarm_schedule(
    State(s): State<AppState>,
    Path((worker, run)): Path<(String, String)>,
    h: HeaderMap,
    Json(input): Json<store::swarm_schedule::Recovery>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        Ok(Json(s.store.recover_swarm_schedule_report(
            &worker,
            bearer(&h)?,
            &run,
            input,
            store::now_ms(),
        )?))
    })
    .await
}

async fn worker_swarm_schedule_binding(
    State(s): State<AppState>,
    Path((worker, run)): Path<(String, String)>,
    h: HeaderMap,
    Json(input): Json<BindingRequest>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        Ok(Json(s.store.swarm_schedule_binding(
            &worker,
            bearer(&h)?,
            &run,
            &input.lease_token,
            store::now_ms(),
        )?))
    })
    .await
}

fn observation(headers: &HeaderMap) -> Result<Option<store::idle::Observation>, Fault> {
    let mut state = headers.get_all("x-pilsner-agent-state").iter();
    let mut sequence = headers.get_all("x-pilsner-agent-sequence").iter();
    let pair = (state.next(), sequence.next());
    if pair == (None, None) {
        return Ok(None);
    }
    let invalid = || Fault::Invalid("expected one agent state and sequence".into());
    if state.next().is_some() || sequence.next().is_some() {
        return Err(invalid());
    }
    let idle = match pair.0.map(HeaderValue::as_bytes) {
        Some(b"idle") => true,
        Some(b"active") => false,
        _ => return Err(invalid()),
    };
    let sequence = pair
        .1
        .and_then(|s| s.to_str().ok())
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<i64>().ok())
        .ok_or_else(invalid)?;
    Ok(Some(store::idle::Observation { idle, sequence }))
}

async fn worker_report(
    State(s): State<AppState>,
    Path((id, run)): Path<(String, String)>,
    Extension(grants): Extension<ProjectGrants>,
    h: HeaderMap,
    Json(report): Json<Report>,
) -> Result<Response, Fault> {
    background(move || {
        let mut servers = h.get_all("x-pilsner-session-server").iter();
        let server = servers
            .next()
            .map(|server| {
                server
                    .to_str()
                    .map_err(|_| Fault::Invalid("invalid session server identity".into()))
            })
            .transpose()?;
        if servers.next().is_some() {
            return Err(Fault::Invalid("duplicate session server identity".into()));
        }
        let result = s.store.report_with_projects(
            &id,
            &run,
            bearer(&h)?,
            report,
            store::now_ms(),
            store::ReportContext {
                grants: Some(&grants),
                observation: observation(&h)?,
                session_server: server,
            },
        );
        match result {
            Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
            Err(Fault::Conflict(message)) if message == store::trigger_outputs::MISSING_FINISH => {
                let mut response = Fault::Conflict(message).into_response();
                response.headers_mut().insert(
                    "x-pilsner-trigger-outcome",
                    HeaderValue::from_static("missing-finish"),
                );
                Ok(response)
            }
            Err(error) => Err(error),
        }
    })
    .await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingRequest {
    lease_token: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SteerRequest {
    lease_token: String,
    #[serde(default)]
    allow_plain: bool,
}

async fn worker_steer(
    State(s): State<AppState>,
    Path((worker, run)): Path<(String, String)>,
    h: HeaderMap,
    Json(request): Json<SteerRequest>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        Ok(Json(json!({"job": s.store.claim_steering(
        &worker, bearer(&h)?, &run, &request.lease_token, store::now_ms(), request.allow_plain,
    )?})))
    })
    .await
}

async fn worker_steering_finished(
    State(s): State<AppState>,
    Path((worker, run)): Path<(String, String)>,
    h: HeaderMap,
    Json(request): Json<BindingRequest>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        Ok(Json(json!({"finished":s.store.steering_finished(
        &worker,bearer(&h)?,&run,&request.lease_token,store::now_ms(),
    )?})))
    })
    .await
}

async fn worker_experiment_binding(
    State(s): State<AppState>,
    Path((id, run)): Path<(String, String)>,
    h: HeaderMap,
    Json(request): Json<BindingRequest>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        Ok(Json(s.store.experiment_binding(
            &id,
            bearer(&h)?,
            &run,
            &request.lease_token,
            store::now_ms(),
        )?))
    })
    .await
}

async fn worker_execution_binding(
    State(s): State<AppState>,
    Path((id, run)): Path<(String, String)>,
    h: HeaderMap,
    Json(request): Json<BindingRequest>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        Ok(Json(s.store.execution_binding(
            &id,
            bearer(&h)?,
            &run,
            &request.lease_token,
            store::now_ms(),
        )?))
    })
    .await
}

async fn home() -> Html<&'static str> {
    Html(include_str!("ui.html"))
}
async fn stylesheet() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("ui.css"),
    )
}
async fn script() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("ui.js"),
    )
}

// GitHub signs the original request, including the form wrapper. Decode only
// after verification so the two delivery formats use the same admission path.
fn github_payload(headers: &HeaderMap, body: &[u8]) -> Result<Value, Fault> {
    #[derive(Deserialize)]
    struct Envelope {
        payload: String,
    }
    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or_default()
        .trim();
    let invalid = || Fault::Invalid("invalid GitHub payload".into());
    if media_type.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        let form: Envelope = serde_urlencoded::from_bytes(body).map_err(|_| invalid())?;
        serde_json::from_str(&form.payload).map_err(|_| invalid())
    } else {
        serde_json::from_slice(body).map_err(|_| invalid())
    }
}

async fn github_event(
    State(s): State<AppState>,
    h: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        use hmac::{Hmac, KeyInit, Mac};
        let cfg = s.integration.ok_or(Fault::NotFound)?;
        let signature: [u8; 32] = h
            .get("x-hub-signature-256")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("sha256="))
            .and_then(parse_hex)
            .ok_or(Fault::Unauthorized)?;
        let mut mac =
            Hmac::<sha2::Sha256>::new_from_slice(&cfg.secret).map_err(|_| Fault::Internal)?;
        mac.update(&body);
        mac.verify_slice(&signature)
            .map_err(|_| Fault::Unauthorized)?;
        let kind = h
            .get("x-github-event")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| Fault::Invalid("missing GitHub event name".into()))?;
        let delivery = h
            .get("x-github-delivery")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| Fault::Invalid("missing GitHub delivery identifier".into()))?;
        let raw = github_payload(&h, &body)?;
        // A reply from the configured GitHub App must never trigger another run.
        if kind == "issue_comment"
            && (raw["sender"]["type"] == "Bot"
                || raw["comment"]["body"]
                    .as_str()
                    .is_some_and(crate::replies::is_completion))
        {
            return Ok((StatusCode::ACCEPTED, Json(json!({"ignored":true}))).into_response());
        }
        let Some(event) = normalize_github(kind, cfg.connection, &raw) else {
            return Ok((StatusCode::ACCEPTED, Json(json!({"ignored":true}))).into_response());
        };
        let target = (|| {
            crate::replies::ReplyTarget::github(
                event.resource.as_deref()?,
                event
                    .context
                    .as_ref()?
                    .pointer("/github/number")?
                    .as_u64()?,
            )
        })();
        Ok((
            StatusCode::ACCEPTED,
            Json(
                s.store
                    .ingest_signed_with_reply(&cfg.org, delivery, &signature, event, target)?,
            ),
        )
            .into_response())
    })
    .await
}

fn normalize_github(kind: &str, connection: String, raw: &Value) -> Option<Event> {
    let action = raw.get("action").and_then(Value::as_str).unwrap_or("");
    let pr = raw
        .get("pull_request")
        .or_else(|| raw.pointer("/issue/pull_request"));
    let source = match (kind, action) {
        ("push", _) => "github.push",
        ("issues", "opened") => "github.issue_created",
        ("issues", "labeled") => "github.issue_label_added",
        ("pull_request", "opened") => "github.pull_request_created",
        ("pull_request", "ready_for_review") => "github.pull_request_ready_for_review",
        ("pull_request", "synchronize") => "github.pull_request_synchronized",
        ("pull_request", "labeled") => "github.pull_request_label_added",
        ("issue_comment", "created") if pr.is_some() => "github.pull_request_comment_created",
        ("issue_comment", "created") => "github.issue_comment_created",
        _ => return None,
    };
    let subject = raw.get("issue").or(pr).unwrap_or(&Value::Null);
    let text = if kind == "issue_comment" {
        raw.pointer("/comment/body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into()
    } else {
        let title = subject.get("title").and_then(Value::as_str).unwrap_or("");
        let body = subject.get("body").and_then(Value::as_str).unwrap_or("");
        if title.is_empty() {
            body.into()
        } else {
            format!("{title}\n{body}")
        }
    };
    let string = |path: &str| raw.pointer(path).and_then(Value::as_str).map(str::to_owned);
    let resource = Some(string("/repository/full_name")?);
    // An association belongs to the author of the carried object, never to
    // a different sender acting on it. For comments, the object is the comment.
    let authored = if kind == "issue_comment" {
        &raw["comment"]
    } else {
        subject
    };
    let author = authored
        .pointer("/user/login")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    let actor = string("/sender/login").or_else(|| {
        (kind == "issue_comment")
            .then(|| author.map(str::to_owned))
            .flatten()
    });
    let github_association =
        if kind != "push" && actor.as_deref().is_some_and(|actor| Some(actor) == author) {
            authored
                .get("author_association")
                .and_then(|value| serde_json::from_value(value.clone()).ok())
        } else {
            None
        };
    let labels = subject
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| l.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect();
    Some(Event {
        source: source.into(),
        connection: Some(connection),
        actor,
        github_association,
        linear_scope: None,
        chat: None,
        resource,
        channel: None,
        label: string("/label/name"),
        labels,
        body: text,
        inputs: BTreeMap::new(),
        context: Some(
            json!({"github":{"number":subject.get("number"),"url":subject.get("html_url")}}),
        ),
    })
}
