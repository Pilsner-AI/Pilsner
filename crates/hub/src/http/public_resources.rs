//! Read-only configuration metadata for the caller's own organization.
use super::{AppState, background, bearer, public_validate as common};
use crate::{
    catalog::IntegrationCatalog,
    store::{Fault, PublicScope},
};
use axum::{
    Extension, Json,
    body::Body,
    extract::State,
    http::{Method, Request, StatusCode},
    response::{IntoResponse, Response},
};

pub(super) async fn configuration(
    State(state): State<AppState>,
    Extension(catalog): Extension<IntegrationCatalog>,
    request: Request<Body>,
) -> Response {
    list(state, catalog, request, false).await
}

pub(super) async fn setup(
    State(state): State<AppState>,
    Extension(catalog): Extension<IntegrationCatalog>,
    request: Request<Body>,
) -> Response {
    list(state, catalog, request, true).await
}

async fn list(
    state: AppState,
    catalog: IntegrationCatalog,
    request: Request<Body>,
    setup: bool,
) -> Response {
    if request.method() != Method::GET {
        return common::list_method_not_allowed(request.headers().clone()).await;
    }
    let id = common::correlation(request.headers());
    let scope = PublicScope::Validate;
    let auth = match bearer(request.headers()) {
        Ok(auth) => auth.to_owned(),
        Err(fault) => return common::authorization_problem_for(id, fault, scope.name()),
    };
    let result = background(move || {
        if setup {
            let org = state.store.public_org(&auth, scope)?;
            return Ok(catalog.setup(&org));
        }
        let (org, workers) = state.store.public_daemons(&auth)?;
        let mut resources = catalog.configuration(&org);
        resources["daemons"] = serde_json::Value::Array(workers);
        Ok(resources)
    })
    .await;
    match result {
        Ok(resources) => common::correlated(id, Json(resources).into_response()),
        Err(fault @ (Fault::Unauthorized | Fault::Forbidden)) => {
            common::authorization_problem_for(id, fault, scope.name())
        }
        Err(_) => common::problem(
            id,
            StatusCode::SERVICE_UNAVAILABLE,
            "infrastructure_unavailable",
            "Service unavailable",
            "The resource directory is unavailable. Retry later.",
            None,
        ),
    }
}
