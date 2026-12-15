use axum::{
    Router,
    http::header,
    response::{IntoResponse, Response},
    routing::get,
};

pub(crate) fn router() -> Router {
    Router::new()
        .route(
            "/console",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../web/index.html"),
                )
            }),
        )
        .route(
            "/console/site.css",
            get(|| async { asset("text/css; charset=utf-8", include_str!("../web/site.css")) }),
        )
        .route(
            "/console/app.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/app.js"),
                )
            }),
        )
}

fn asset(content_type: &'static str, source: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CONTENT_SECURITY_POLICY,
             "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"),
        ],
        source,
    ).into_response()
}
