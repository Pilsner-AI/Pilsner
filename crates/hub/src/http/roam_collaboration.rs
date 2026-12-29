use crate::{
    http::AppState,
    store::{self, Fault},
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MembershipInput {
    pub subject_kind: String,
    pub role: String,
    pub expected_revision: Option<i64>,
    pub expires_ms: Option<i64>,
}

fn actor(headers: &HeaderMap) -> Result<String, Fault> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_owned())
        .ok_or(Fault::Unauthorized)
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Path((org, workspace)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<Vec<store::collaboration::HubCollaborationMembership>>, Fault> {
    let token = actor(&headers)?;
    super::background(move || {
        state.store.require(&org, &token, "projects:read")?;
        Ok(Json(
            state
                .store
                .list_collaboration_memberships(&org, &workspace)?,
        ))
    })
    .await
}

pub(crate) async fn upsert(
    State(state): State<AppState>,
    Path((org, workspace, subject_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    Json(input): Json<MembershipInput>,
) -> Result<impl axum::response::IntoResponse, Fault> {
    let token = actor(&headers)?;
    let actor_id = token.clone();
    super::background(move || {
        state.store.require(&org, &token, "configure")?;
        let now = crate::store::now_ms();
        let member = store::collaboration::HubCollaborationMembership {
            id: Uuid::new_v4().to_string(),
            org: org.clone(),
            workspace: workspace.clone(),
            subject_id,
            subject_kind: input.subject_kind,
            role: input.role,
            revision: input
                .expected_revision
                .unwrap_or(0)
                .saturating_add(1)
                .max(1),
            created_ms: now,
            updated_ms: now,
            expires_ms: input.expires_ms,
            revoked_ms: None,
        };
        let result = state.store.set_collaboration_membership(
            &member,
            input.expected_revision,
            &actor_id,
        )?;
        Ok((StatusCode::OK, Json(result)))
    })
    .await
}

pub(crate) async fn revoke(
    State(state): State<AppState>,
    Path((org, workspace, subject_id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Json<store::collaboration::HubCollaborationMembership>, Fault> {
    let token = actor(&headers)?;
    let actor_id = token.clone();
    super::background(move || {
        state.store.require(&org, &token, "configure")?;
        let current = state
            .store
            .collaboration_membership(&org, &workspace, &subject_id)?
            .ok_or(Fault::NotFound)?;
        Ok(Json(state.store.revoke_collaboration_membership(
            &org,
            &workspace,
            &subject_id,
            current.revision,
            &actor_id,
            crate::store::now_ms(),
        )?))
    })
    .await
}
