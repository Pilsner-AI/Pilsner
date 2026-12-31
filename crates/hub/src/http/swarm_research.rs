use super::*;
use crate::store::{ReviewedResearch, swarm_research::Offer};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Issue {
    delivery_key: String,
    reviewed_research: ReviewedResearch,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cancel {
    offer: Offer,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Claim {
    offer: Offer,
    attempt_id: String,
}

fn unique_bearer(headers: &HeaderMap) -> Result<&str, Fault> {
    if headers.get_all(header::AUTHORIZATION).iter().count() != 1 {
        return Err(Fault::Unauthorized);
    }
    bearer(headers)
}

pub(super) async fn issue(
    State(s): State<AppState>,
    Path((org, name)): Path<(String, String)>,
    h: HeaderMap,
    Json(input): Json<Issue>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        let offer = s.store.issue_swarm_research_offer(
            &org,
            &name,
            unique_bearer(&h)?,
            &input.delivery_key,
            input.reviewed_research,
            store::now_ms,
        )?;
        Ok((StatusCode::CREATED, Json(json!({"offer":offer}))))
    })
    .await
}

pub(super) async fn cancel(
    State(s): State<AppState>,
    Path((org, name)): Path<(String, String)>,
    h: HeaderMap,
    Json(input): Json<Cancel>,
) -> Result<StatusCode, Fault> {
    background(move || {
        s.store.cancel_swarm_research_offer(
            &org,
            &name,
            unique_bearer(&h)?,
            &input.offer,
            store::now_ms(),
        )?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub(super) async fn claim(
    State(s): State<AppState>,
    Path((id, run)): Path<(String, String)>,
    h: HeaderMap,
    Json(input): Json<Claim>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        let job = s.store.claim_swarm_research_offer(
            &id,
            unique_bearer(&h)?,
            &run,
            &input.offer,
            &input.attempt_id,
            store::now_ms,
        )?;
        Ok(Json(json!({"job":job})))
    })
    .await
}
