use crate::{
    approval::{ApprovalRequest, MAX_APPROVAL_SECONDS},
    audit_hold::AuditHoldRange,
    audit_policy::AuditPolicy,
    enrollment::EnrollmentProof,
    fleet::{
        GroupPolicyRollout, MAX_ROLLOUT_BYTES, MachineGroupUpdate, MachineProof, PolicyRollout,
    },
    simulation::{DraftSimulationRequest, SimulationRequest},
    store::{Store, StoreError},
    valid_id,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Path, Query, Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::{Choice, ConstantTimeEq};
use thiserror::Error;

#[derive(Clone)]
pub struct Management {
    store: Arc<Store>,
    credentials: Arc<[ScopedCredential]>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    #[cfg(feature = "managed-hooks")]
    hooks: Option<Arc<(crate::hooks::HookTrust, crate::hooks::HookRuntime)>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Reader,
    Administrator,
    Provisioner,
}

#[derive(Clone)]
pub struct ScopedCredential {
    organization_id: String,
    role: Role,
    token_hash: [u8; 32],
}

#[derive(Debug, Error)]
#[error("invalid management authentication configuration")]
pub struct InvalidCredential;

impl ScopedCredential {
    /// The configuration holds only a SHA-256 digest of a high-entropy bearer token.
    pub fn new(
        organization_id: String,
        role: Role,
        token_sha256: &str,
    ) -> Result<Self, InvalidCredential> {
        if !valid_id(&organization_id) {
            return Err(InvalidCredential);
        }
        Ok(Self {
            organization_id,
            role,
            token_hash: hex32(token_sha256)?,
        })
    }
}

pub fn hex32(value: &str) -> Result<[u8; 32], InvalidCredential> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(InvalidCredential);
    }
    let mut bytes = [0; 32];
    for (i, slot) in bytes.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16).map_err(|_| InvalidCredential)?;
    }
    Ok(bytes)
}

pub fn utc_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock predates unix epoch")
        .as_secs()
        .try_into()
        .expect("system clock exceeds supported unix time")
}

impl Management {
    pub fn new(
        store: Arc<Store>,
        credentials: Vec<ScopedCredential>,
    ) -> Result<Self, InvalidCredential> {
        Self::with_clock(store, credentials, utc_seconds)
    }

    pub fn with_clock(
        store: Arc<Store>,
        credentials: Vec<ScopedCredential>,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Result<Self, InvalidCredential> {
        if credentials.is_empty()
            || credentials.iter().enumerate().any(|(index, credential)| {
                credentials[index + 1..]
                    .iter()
                    .any(|other| bool::from(other.token_hash.ct_eq(&credential.token_hash)))
            })
        {
            return Err(InvalidCredential);
        }
        Ok(Self {
            store,
            credentials: credentials.into(),
            clock: Arc::new(clock),
            #[cfg(feature = "managed-hooks")]
            hooks: None,
        })
    }

    #[cfg(feature = "managed-hooks")]
    pub fn with_hooks(
        mut self,
        trust: crate::hooks::HookTrust,
        runtime: crate::hooks::HookRuntime,
    ) -> Self {
        self.hooks = Some(Arc::new((trust, runtime)));
        self
    }

    pub fn router(self) -> Router {
        let scim = crate::scim::router(self.clone());
        let router = Router::new();
        #[cfg(feature = "managed-hooks")]
        let router = router.route(
            "/v1/organizations/{org}/machines/{machine}/hooks",
            put(install_hook),
        );
        router
            .route("/v1/organizations/{org}/license", put(install_license))
            .route("/v1/organizations/{org}/machines", get(fleet_inventory))
            .route(
                "/v1/organizations/{org}/machine-groups/{group}",
                get(machine_group)
                    .put(set_machine_group)
                    .layer(DefaultBodyLimit::max(64 * 1024)),
            )
            .route(
                "/v1/organizations/{org}/machine-groups/{group}/policy-rollouts/preview",
                post(group_rollout::<true>).layer(DefaultBodyLimit::max(MAX_ROLLOUT_BYTES)),
            )
            .route(
                "/v1/organizations/{org}/machine-groups/{group}/policy-rollouts",
                post(group_rollout::<false>).layer(DefaultBodyLimit::max(MAX_ROLLOUT_BYTES)),
            )
            .route(
                "/v1/organizations/{org}/policy-rollouts/preview",
                post(policy_rollout::<true>).layer(DefaultBodyLimit::max(MAX_ROLLOUT_BYTES)),
            )
            .route(
                "/v1/organizations/{org}/policy-rollouts",
                post(policy_rollout::<false>).layer(DefaultBodyLimit::max(MAX_ROLLOUT_BYTES)),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/license",
                get(status),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/policy",
                put(install_policy),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/policy/fetch",
                post(fetch_machine_policy).layer(DefaultBodyLimit::max(4_096)),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/policy/history",
                get(policy_history),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/policy/rollback/preview",
                post(rollback_policy::<true>).layer(DefaultBodyLimit::max(MAX_ROLLOUT_BYTES)),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/policy/rollback",
                post(rollback_policy::<false>).layer(DefaultBodyLimit::max(MAX_ROLLOUT_BYTES)),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/evaluate",
                post(evaluate),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/simulate-policy",
                post(simulate_policy).layer(DefaultBodyLimit::max(12 * 1024)),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/simulate-draft-policy",
                post(simulate_draft_policy).layer(DefaultBodyLimit::max(64 * 1024)),
            )
            .route("/v1/organizations/{org}/audit", get(audit))
            .route(
                "/v1/organizations/{org}/audit/delivery/{sink}",
                get(audit_delivery_status),
            )
            .route("/v1/organizations/{org}/audit-holds", get(audit_holds))
            .route(
                "/v1/organizations/{org}/audit-holds/{hold}",
                get(audit_hold)
                    .put(place_audit_hold)
                    .delete(release_audit_hold)
                    .layer(DefaultBodyLimit::max(1024)),
            )
            .route(
                "/v1/organizations/{org}/audit-policy",
                get(audit_policy).put(set_audit_policy),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/approvals",
                post(mint_approval).delete(revoke_approvals),
            )
            .route(
                "/v1/organizations/{org}/identity-links",
                post(link_identity),
            )
            .route(
                "/v1/organizations/{org}/identity-links/{provider}/{user}",
                axum::routing::delete(unlink_identity),
            )
            .route(
                "/v1/organizations/{org}/users/{user}/sessions",
                axum::routing::delete(revoke_sessions),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/enrollment",
                post(mint_enrollment)
                    .put(complete_enrollment)
                    .delete(reset_enrollment),
            )
            .route(
                "/v1/organizations/{org}/machines/{machine}/identity",
                get(identity),
            )
            .layer(DefaultBodyLimit::max(384 * 1024))
            .with_state(self)
            .merge(scim)
            .merge(crate::console::router())
    }

    fn authorize(&self, headers: &HeaderMap, org: &str, write: bool) -> Result<(), ApiError> {
        self.authorize_for(headers, org, |role| match role {
            Role::Reader => !write,
            Role::Administrator => true,
            Role::Provisioner => false,
        })
    }

    pub(crate) fn authorize_provisioning(
        &self,
        headers: &HeaderMap,
        org: &str,
    ) -> Result<(), ApiError> {
        self.authorize_for(headers, org, |role| {
            matches!(role, Role::Provisioner | Role::Administrator)
        })
    }

    fn authorize_for(
        &self,
        headers: &HeaderMap,
        org: &str,
        allowed_role: impl Fn(Role) -> bool,
    ) -> Result<(), ApiError> {
        let token = headers
            .get(AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.split_once(' '))
            .filter(|(scheme, token)| {
                scheme.eq_ignore_ascii_case("bearer")
                    && (32..=128).contains(&token.len())
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
            .map(|(_, token)| token)
            .ok_or(ApiError::Unauthorized)?;
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let (known, allowed) = self.credentials.iter().fold(
            (Choice::from(0), Choice::from(0)),
            |(known, allowed), credential| {
                let matches = credential.token_hash.ct_eq(&digest);
                let scope = credential.organization_id == org && allowed_role(credential.role);
                (
                    known | matches,
                    allowed | (matches & Choice::from(scope as u8)),
                )
            },
        );
        if bool::from(allowed) {
            Ok(())
        } else if bool::from(known) {
            Err(ApiError::Forbidden)
        } else {
            Err(ApiError::Unauthorized)
        }
    }

    pub(crate) async fn db<F, R>(&self, func: F) -> Result<Json<R>, ApiError>
    where
        F: FnOnce(Arc<Store>, i64) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        let store = self.store.clone();
        let now = (self.clock)();
        tokio::task::spawn_blocking(move || func(store, now))
            .await
            .map_err(|_| ApiError::Unavailable)?
            .map(Json)
            .map_err(ApiError::Store)
    }
}

#[derive(Debug)]
pub(crate) enum ApiError {
    Unauthorized,
    MachineGroupNotFound,
    Forbidden,
    TooLarge,
    Unavailable,
    Store(StoreError),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (code, message) = match self {
            Self::MachineGroupNotFound => (StatusCode::NOT_FOUND, "machine_group_not_found"),
            Self::Unauthorized | Self::Store(StoreError::InvalidMachineProof) => {
                (StatusCode::UNAUTHORIZED, "unauthorized")
            }
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            Self::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "request_too_large"),
            Self::Store(StoreError::WrongScope) => (StatusCode::FORBIDDEN, "wrong_scope"),
            Self::Store(StoreError::PolicyDenied) => (StatusCode::FORBIDDEN, "policy_denied"),
            Self::Store(StoreError::AuditHoldNotFound) => {
                (StatusCode::NOT_FOUND, "audit_hold_not_found")
            }
            Self::Store(StoreError::AuditHoldConflict) => {
                (StatusCode::CONFLICT, "audit_hold_conflict")
            }
            Self::Store(StoreError::AuditCapacity) => {
                (StatusCode::SERVICE_UNAVAILABLE, "audit_capacity_exhausted")
            }
            Self::Store(StoreError::IdentityNotFound) => {
                (StatusCode::NOT_FOUND, "identity_not_found")
            }
            Self::Store(StoreError::DraftTargetUnavailable) => {
                (StatusCode::CONFLICT, "draft_target_unavailable")
            }
            Self::Store(
                StoreError::RevisionConflict
                | StoreError::LicenseIdentityChanged
                | StoreError::Revoked
                | StoreError::MachineAlreadyEnrolled
                | StoreError::IdentityConflict,
            ) => (StatusCode::CONFLICT, "license_or_policy_conflict"),
            Self::Store(StoreError::EnterpriseInactive | StoreError::LeaseOutOfBounds) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "enterprise_or_lease_inactive",
            ),
            Self::Store(
                StoreError::Signature(_)
                | StoreError::InvalidAuditHold
                | StoreError::InvalidPaging
                | StoreError::InvalidRollout
                | StoreError::InvalidEnrollment
                | StoreError::InvalidIdentity
                | StoreError::InvalidApproval
                | StoreError::InvalidSimulation
                | StoreError::InvalidHook,
            ) => (StatusCode::BAD_REQUEST, "invalid_request"),
            Self::Unavailable | Self::Store(_) => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        };
        (code, Json(serde_json::json!({ "error": message }))).into_response()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MintApproval {
    scope: ApprovalRequest,
    seconds: Option<i64>,
}

#[cfg(feature = "managed-hooks")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallHook {
    signed: String,
    wasm: String,
    approval: String,
}

#[cfg(feature = "managed-hooks")]
async fn install_hook(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<InstallHook>,
) -> Result<impl IntoResponse, ApiError> {
    use crate::{
        gate::{Action, Gate, ManagedRequest},
        hooks::{MANAGEMENT_PRINCIPAL, MAX_MODULE_BYTES},
    };
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    state.authorize(&headers, &org, true)?;
    let hooks = state.hooks.clone().ok_or(ApiError::Unavailable)?;
    if body.wasm.len() > MAX_MODULE_BYTES.div_ceil(3) * 4 {
        return Err(ApiError::Store(StoreError::InvalidHook));
    }
    let wasm = URL_SAFE_NO_PAD
        .decode(body.wasm)
        .map_err(|_| ApiError::Store(StoreError::InvalidHook))?;
    state
        .db(move |store, now| {
            let manifest = hooks.0.verify(&body.signed, &wasm)?;
            let resource = manifest.resource();
            let actor = ManagedRequest {
                subject: MANAGEMENT_PRINCIPAL,
                groups: &Default::default(),
                repository: Some(&manifest.repository_id),
                action: Action::HookInstall,
                resource: &resource,
            };
            Gate::new(&store, &org, &machine).install_hook(
                crate::hooks::HookContext {
                    runtime: &hooks.1,
                    trust: &hooks.0,
                },
                &actor,
                &body.signed,
                &wasm,
                &body.approval,
                now,
            )
        })
        .await
}

async fn mint_approval(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<MintApproval>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    let approval = state
        .db(move |store, now| {
            store.mint_approval(
                &org,
                &machine,
                &body.scope,
                body.seconds.unwrap_or(MAX_APPROVAL_SECONDS),
                now,
            )
        })
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], approval))
}

async fn revoke_approvals(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| {
            Ok(serde_json::json!({"revoked":store.revoke_approvals(&org, &machine, now)?}))
        })
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    signed: String,
}

async fn install_license(
    State(state): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Signed>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| store.install_license(&org, &body.signed, now))
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FleetPage {
    after: Option<String>,
    limit: Option<usize>,
}

async fn fleet_inventory(
    State(state): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    query: Result<Query<FleetPage>, axum::extract::rejection::QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, false)?;
    let Query(page) = query.map_err(|_| ApiError::Store(StoreError::InvalidPaging))?;
    let inventory = state
        .db(move |store, now| {
            store.fleet_inventory(&org, page.after.as_deref(), page.limit.unwrap_or(25), now)
        })
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], inventory))
}

async fn status(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, false)?;
    state
        .db(move |store, now| store.license_status(&org, &machine, now))
        .await
}

async fn admin_input<T: serde::de::DeserializeOwned>(
    state: &Management,
    org: &str,
    request: Request,
) -> Result<T, ApiError> {
    state.authorize(request.headers(), org, true)?;
    Json::<T>::from_request(request, state)
        .await
        .map(|Json(input)| input)
        .map_err(|error| match error.status() {
            StatusCode::PAYLOAD_TOO_LARGE => ApiError::TooLarge,
            _ => ApiError::Store(StoreError::InvalidRollout),
        })
}

async fn machine_group(
    State(state): State<Management>,
    Path((org, group)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, false)?;
    let Json(found) = state
        .db(move |store, now| store.machine_group(&org, &group, now))
        .await?;
    let result = found.ok_or(ApiError::MachineGroupNotFound)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(result),
    ))
}

async fn set_machine_group(
    State(state): State<Management>,
    Path((org, group)): Path<(String, String)>,
    request: Request,
) -> Result<impl IntoResponse, ApiError> {
    let update: MachineGroupUpdate = admin_input(&state, &org, request).await?;
    let result = state
        .db(move |store, now| store.set_machine_group(&org, &group, &update, now))
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

async fn group_rollout<const PREVIEW: bool>(
    State(state): State<Management>,
    Path((org, group)): Path<(String, String)>,
    request: Request,
) -> Result<impl IntoResponse, ApiError> {
    let batch: GroupPolicyRollout = admin_input(&state, &org, request).await?;
    let result = state
        .db(move |store, now| store.rollout_group_policies(&org, &group, &batch, PREVIEW, now))
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

async fn policy_rollout<const PREVIEW: bool>(
    State(state): State<Management>,
    Path(org): Path<String>,
    request: Request,
) -> Result<impl IntoResponse, ApiError> {
    let batch: PolicyRollout = admin_input(&state, &org, request).await?;
    let result = state
        .db(move |store, now| store.rollout_policies(&org, &batch, PREVIEW, now))
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryPage {
    before: Option<u64>,
    limit: Option<usize>,
}

async fn policy_history(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
    query: Result<Query<HistoryPage>, axum::extract::rejection::QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, false)?;
    let Query(page) = query.map_err(|_| ApiError::Store(StoreError::InvalidPaging))?;
    let result = state
        .db(move |store, now| {
            store.policy_history(&org, &machine, page.before, page.limit.unwrap_or(25), now)
        })
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

async fn rollback_policy<const PREVIEW: bool>(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    request: Request,
) -> Result<impl IntoResponse, ApiError> {
    let change: crate::fleet::PolicyRollback = admin_input(&state, &org, request).await?;
    let result = state
        .db(move |store, now| store.rollback_policy(&org, &machine, &change, PREVIEW, now))
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

async fn install_policy(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Signed>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| store.install_policy(&org, &machine, &body.signed, now))
        .await
}

async fn fetch_machine_policy(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    Json(proof): Json<MachineProof>,
) -> Result<impl IntoResponse, ApiError> {
    let policy = state
        .db(move |store, now| store.fetch_machine_policy(&org, &machine, &proof, now))
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], policy))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evaluation {
    subject: String,
    action: String,
    resource: String,
}

async fn evaluate(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Evaluation>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, false)?;
    state
        .db(move |store, now| {
            store.evaluate(
                &org,
                &machine,
                &body.subject,
                &body.action,
                &body.resource,
                now,
            )
        })
        .await
}

#[derive(Deserialize)]
struct Paging {
    #[serde(default)]
    after: i64,
    limit: Option<u32>,
}

async fn simulate_policy(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<SimulationRequest>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, false)?;
    let result = state
        .db(move |store, now| store.simulate_policy(&org, &machine, &body, now))
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

async fn simulate_draft_policy(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<DraftSimulationRequest>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    let result = state
        .db(move |store, now| store.simulate_draft_policy(&org, &machine, &body, now))
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

async fn audit(
    State(state): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Query(page): Query<Paging>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, false)?;
    state
        .db(move |store, _| store.audit_events(&org, page.after, page.limit.unwrap_or(100)))
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditHoldPage {
    after: Option<String>,
    limit: Option<u32>,
}

async fn audit_holds(
    State(state): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Query(page): Query<AuditHoldPage>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    let result = state
        .db(move |store, _| {
            store.audit_holds(&org, page.after.as_deref(), page.limit.unwrap_or(25))
        })
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

async fn audit_hold(
    State(state): State<Management>,
    Path((org, hold)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    let result = state
        .db(move |store, _| store.audit_hold(&org, &hold))
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

async fn place_audit_hold(
    State(state): State<Management>,
    Path((org, hold)): Path<(String, String)>,
    headers: HeaderMap,
    Json(range): Json<AuditHoldRange>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| store.place_audit_hold(&org, &hold, range, now))
        .await
}

async fn release_audit_hold(
    State(state): State<Management>,
    Path((org, hold)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| store.release_audit_hold(&org, &hold, now))
        .await
}

async fn audit_policy(
    State(state): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state.db(move |store, _| store.audit_policy(&org)).await
}

async fn audit_delivery_status(
    State(state): State<Management>,
    Path((org, sink)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, false)?;
    let result = state
        .db(move |store, _| store.audit_delivery_status(&org, &sink))
        .await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], result))
}

async fn set_audit_policy(
    State(state): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AuditPolicy>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| store.set_audit_policy(&org, body, now))
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnrollmentDuration {
    seconds: i64,
}

async fn mint_enrollment(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<EnrollmentDuration>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| {
            let token = store.mint_enrollment(&org, &machine, body.seconds, now)?;
            Ok(serde_json::json!({ "token": token }))
        })
        .await
}

async fn complete_enrollment(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    Json(proof): Json<EnrollmentProof>,
) -> Result<impl IntoResponse, ApiError> {
    state
        .db(move |store, now| store.complete_enrollment(&org, &machine, &proof, now))
        .await
}

async fn identity(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, false)?;
    state
        .db(move |store, now| store.machine_identity(&org, &machine, now))
        .await
}

async fn reset_enrollment(
    State(state): State<Management>,
    Path((org, machine)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| store.reset_enrollment(&org, &machine, now))
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityLink {
    provider: String,
    subject: String,
    user_id: String,
}

async fn link_identity(
    State(state): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Json(body): Json<IdentityLink>,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| {
            store.link_identity(&org, &body.provider, &body.subject, &body.user_id, now)?;
            Ok(serde_json::json!({"linked": true}))
        })
        .await
}

async fn revoke_sessions(
    State(state): State<Management>,
    Path((org, user)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    state
        .db(move |store, now| {
            Ok(serde_json::json!({"revoked": store.revoke_sessions(&org, &user, now)?}))
        })
        .await
}

async fn unlink_identity(
    State(state): State<Management>,
    Path((org, provider, user)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    state.authorize(&headers, &org, true)?;
    let Json(()) = state
        .db(move |store, now| store.unlink_identity(&org, &provider, &user, now))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
