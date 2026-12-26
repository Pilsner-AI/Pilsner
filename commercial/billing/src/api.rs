use crate::{
    Db, Interval,
    contact::Submission,
    stripe::{Client, Pricing, verified_event},
    stripe_id,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use pilsner_enterprise::http::utc_seconds;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use url::Url;
use zeroize::Zeroizing;

#[path = "../../site/guides.rs"]
mod guides;

pub struct App {
    pub db: Arc<Db>,
    pub stripe: Option<Client>,
    pub pricing: Pricing,
    pub origin: Url,
    pub webhook_secret: Option<Zeroizing<String>>,
    pub downloads: Vec<Download>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Download {
    pub platform: String,
    pub version: String,
    pub url: Url,
    pub sha256: String,
}

impl Download {
    pub fn valid(&self) -> bool {
        !self.platform.is_empty()
            && !self.version.is_empty()
            && self.url.scheme() == "https"
            && self.url.host().is_some()
            && self.url.username().is_empty()
            && self.url.password().is_none()
            && self.sha256.len() == 64
            && self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

pub fn router(state: Arc<App>) -> Router {
    let mut site = Router::new();
    for guide in guides::GUIDES {
        site = site.route(
            guide.path,
            get(move || async move {
                let html = include_str!("../../site/index.html")
                    .replace("<!-- guide -->", &guide.render());
                asset(
                    "text/html; charset=utf-8",
                    guides::with_metadata(
                        guides::with_search(&html),
                        &format!("{} | Pilsner", guide.title),
                        guide.description,
                    ),
                )
            }),
        );
    }
    site.route("/", get(page))
        .route("/pricing", get(page))
        .route("/docs", get(page))
        .route("/download", get(page))
        .route("/account", get(page))
        .route("/sales", get(page))
        .route(
            "/pilsner-logo.svg",
            get(|| async { asset("image/svg+xml", include_str!("../../site/pilsner-logo.svg")) }),
        )
        .route(
            "/pilsner-icon.svg",
            get(|| async { asset("image/svg+xml", include_str!("../../site/pilsner-icon.svg")) }),
        )
        .route(
            "/pilsner-mark.svg",
            get(|| async { asset("image/svg+xml", include_str!("../../site/pilsner-mark.svg")) }),
        )
        .route(
            "/meadow.svg",
            get(|| async { asset("image/svg+xml", include_str!("../../site/meadow.svg")) }),
        )
        .route(
            "/demo.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../../site/demo.js"),
                )
            }),
        )
        .route(
            "/fonts/dm-sans.woff2",
            get(|| async {
                asset(
                    "font/woff2",
                    include_bytes!("../../site/fonts/dm-sans.woff2").as_slice(),
                )
            }),
        )
        .route(
            "/fonts/manrope.woff2",
            get(|| async {
                asset(
                    "font/woff2",
                    include_bytes!("../../site/fonts/manrope.woff2").as_slice(),
                )
            }),
        )
        .route(
            "/fonts/ibm-plex-mono.woff2",
            get(|| async {
                asset(
                    "font/woff2",
                    include_bytes!("../../site/fonts/ibm-plex-mono.woff2").as_slice(),
                )
            }),
        )
        .route(
            "/fonts/licenses.txt",
            get(|| async {
                asset(
                    "text/plain; charset=utf-8",
                    concat!(
                        include_str!("../../site/fonts/dm-sans.txt"),
                        "\n",
                        include_str!("../../site/fonts/manrope.txt"),
                        "\n",
                        include_str!("../../site/fonts/ibm-plex-mono.txt")
                    ),
                )
            }),
        )
        .route(
            "/site.css",
            get(|| async {
                asset(
                    "text/css; charset=utf-8",
                    include_str!("../../site/site.css"),
                )
            }),
        )
        .route(
            "/site.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../../site/site.js"),
                )
            }),
        )
        .route("/api/catalog", get(catalog))
        .route("/api/account", get(account))
        .route("/api/account/license", get(license))
        .route("/api/checkout", post(checkout))
        .route("/api/portal", post(portal))
        .route("/api/quantity", post(quantity))
        .route("/api/sales", post(sales))
        .route(
            "/api/contact",
            post(contact)
                .fallback(|| async {
                    fail(
                        StatusCode::METHOD_NOT_ALLOWED,
                        "Use POST to submit a contact request.",
                    )
                })
                .layer(DefaultBodyLimit::max(48 * 1024)),
        )
        .route("/api/stripe/webhook", post(webhook))
        .layer(DefaultBodyLimit::max(512 * 1024))
        .with_state(state)
}

fn asset(content_type: &'static str, source: impl IntoResponse) -> Response {
    ([
        (header::CONTENT_TYPE, content_type),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; img-src 'self'; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"),
    ], source).into_response()
}

async fn page() -> Response {
    asset(
        "text/html; charset=utf-8",
        guides::with_search(include_str!("../../site/index.html")),
    )
}

fn fail(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"error":message})),
    )
        .into_response()
}

fn ok(payload: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(payload)).into_response()
}

fn unavailable() -> Response {
    fail(
        StatusCode::SERVICE_UNAVAILABLE,
        "Service temporarily unavailable.",
    )
}
fn conflict(message: &'static str) -> Response {
    fail(StatusCode::CONFLICT, message)
}

fn authorize(state: &App, headers: &HeaderMap) -> Result<String, Box<Response>> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    state
        .db
        .authenticate(raw)
        .map_err(|_| Box::new(unavailable()))?
        .ok_or_else(|| {
            Box::new(fail(
                StatusCode::UNAUTHORIZED,
                "Enter your billing access key.",
            ))
        })
}

async fn catalog(State(app): State<Arc<App>>) -> Response {
    ok(
        json!({"billing_available":app.stripe.is_some(),"mode":"test","monthly":app.pricing.monthly,"annual":app.pricing.annual,"max_machines":app.pricing.max_machines,"downloads":app.downloads}),
    )
}

async fn account(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let org = match authorize(&app, &headers) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    match app.db.account(&org) {
        Ok(record) => ok(record),
        Err(_) => unavailable(),
    }
}

async fn license(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let org = match authorize(&app, &headers) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    match app.db.license(&org) {
        Ok(Some(signed)) => (
            [
                (header::CONTENT_TYPE, "application/json"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=pilsner-license.json",
                ),
                (header::CACHE_CONTROL, "private, no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            signed,
        )
            .into_response(),
        Ok(None) => fail(
            StatusCode::NOT_FOUND,
            "Signed license has not been fulfilled yet.",
        ),
        Err(_) => unavailable(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Purchase {
    interval: Interval,
    quantity: u32,
}

async fn checkout(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(body): Json<Purchase>,
) -> Response {
    let org = match authorize(&app, &headers) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(stripe) = &app.stripe else {
        return unavailable();
    };
    if !(1..=app.pricing.max_machines).contains(&body.quantity) {
        return fail(
            StatusCode::BAD_REQUEST,
            "Choose a valid number of machines.",
        );
    }
    let canceled = match app.db.subscription(&org) {
        Ok(Some(subscription)) => match stripe.is_terminal(&subscription).await {
            Ok(true) => Some(subscription),
            Ok(false) => {
                return conflict(
                    "An existing subscription is still open. Manage it in the Customer Portal.",
                );
            }
            Err(_) => return unavailable(),
        },
        Ok(None) => None,
        Err(_) => return unavailable(),
    };
    let attempt = match app.db.reserve_checkout(
        &org,
        body.interval,
        body.quantity,
        utc_seconds(),
        canceled.as_ref(),
    ) {
        Ok(value) => value,
        Err(_) => {
            return conflict(if canceled.is_some() {
                "Checkout is unavailable while paid coverage or another Checkout remains. Check your billing account."
            } else {
                "A previous Checkout already exists. Return to it or contact billing."
            });
        }
    };
    let session = if let Some(session) = attempt.session.as_deref() {
        match stripe.checkout_status(session).await {
            Ok(existing) if existing.status == "expired" => {
                if app.db.clear_checkout(&org, &attempt.reference).is_err() {
                    return unavailable();
                }
                return conflict("The previous Checkout expired. Try again to start a new one.");
            }
            Ok(existing) if existing.status == "complete" => {
                match stripe.expired_unpaid(&existing).await {
                    Ok(Some((customer, subscription))) => {
                        if app
                            .db
                            .retire_unpaid_checkout(
                                &org,
                                &attempt,
                                &customer,
                                &subscription,
                                utc_seconds(),
                            )
                            .is_err()
                        {
                            return unavailable();
                        }
                        return conflict(
                            "The previous Checkout expired before payment. Try again to start a new one.",
                        );
                    }
                    Ok(None) => existing,
                    Err(_) => return unavailable(),
                }
            }
            Ok(existing) => existing,
            Err(_) => return unavailable(),
        }
    } else {
        // Stripe requires expiry at least 30 minutes ahead on first creation. Replay the
        // original request on ambiguous failures; never create a second purchase for it.
        match stripe
            .checkout(
                &app.pricing,
                &app.origin,
                &org,
                body.interval,
                body.quantity,
                &attempt,
            )
            .await
        {
            Ok(created) => {
                if app
                    .db
                    .save_checkout(&org, &attempt.reference, &created.id)
                    .is_err()
                {
                    return unavailable();
                }
                created
            }
            Err(_) => return unavailable(),
        }
    };
    match session.redirect() {
        Ok(url) => ok(json!({"url":url})),
        Err(_) => conflict("Checkout is complete or closed. Check your billing account."),
    }
}

async fn portal(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let org = match authorize(&app, &headers) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(stripe) = &app.stripe else {
        return unavailable();
    };
    let subscription = match app.db.subscription(&org) {
        Ok(Some(value)) => value,
        Ok(None) => return conflict("A subscription is not available for this account."),
        Err(_) => return unavailable(),
    };
    match stripe.portal(&app.origin, &subscription).await {
        Ok(url) => ok(json!({"url":url})),
        Err(_) => unavailable(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Quantity {
    quantity: u32,
}

async fn quantity(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(body): Json<Quantity>,
) -> Response {
    let org = match authorize(&app, &headers) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(stripe) = &app.stripe else {
        return unavailable();
    };
    if !(1..=app.pricing.max_machines).contains(&body.quantity) {
        return fail(
            StatusCode::BAD_REQUEST,
            "Choose a valid number of machines.",
        );
    }
    let subscription = match app.db.subscription(&org) {
        Ok(Some(value)) => value,
        Ok(None) => return conflict("A subscription is not available for this account."),
        Err(_) => return unavailable(),
    };
    let entitlement = match app.db.receipt(&org) {
        Ok(Some(value)) => value,
        _ => return unavailable(),
    };
    let current = match stripe.current_quantity(&subscription).await {
        Ok(value) => value,
        Err(_) => return unavailable(),
    };
    if body.quantity == current {
        return ok(json!({"status":"already_set"}));
    }
    let attempt = match app
        .db
        .quantity_attempt(&org, &subscription.subscription, body.quantity)
    {
        Ok(value) => value,
        Err(_) => {
            return conflict("Another quantity change is waiting for payment or reconciliation.");
        }
    };
    // Compare with paid seats: restoring a deferred reduction must not create a second charge.
    let needs_payment = body.quantity > entitlement.quantity;
    match stripe
        .quantity(&subscription, needs_payment, body.quantity, &attempt)
        .await
    {
        Ok(pending) => {
            if !needs_payment && app.db.clear_quantity(&org, &attempt).is_err() {
                return unavailable();
            }
            ok(
                json!({"status":if pending { "waiting_for_payment" } else if needs_payment { "waiting_for_invoice" } else { "effective_next_renewal" }}),
            )
        }
        Err(_) => unavailable(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inquiry {
    email: String,
    message: String,
}

async fn sales(State(app): State<Arc<App>>, Json(body): Json<Inquiry>) -> Response {
    let email = body.email.trim();
    let message = body.message.trim();
    let valid_email = email.split_once('@').is_some_and(|(name, domain)| {
        !name.is_empty() && domain.contains('.') && !domain.contains('@')
    });
    if !valid_email
        || email.len() > 254
        || email.chars().any(|c| c.is_control() || c.is_whitespace())
        || !(10..=3000).contains(&message.len())
        || message
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return fail(
            StatusCode::BAD_REQUEST,
            "Enter a work email and a message between 10 and 3,000 characters.",
        );
    }
    if app.db.sale(email, message, utc_seconds()).is_err() {
        return unavailable();
    }
    (StatusCode::ACCEPTED, Json(json!({"accepted":true}))).into_response()
}

async fn contact(
    State(app): State<Arc<App>>,
    input: Result<Json<Submission>, JsonRejection>,
) -> Response {
    const INVALID: &str = "Invalid contact submission.";
    let submission = match input {
        Ok(Json(submission)) => submission,
        Err(err) => {
            let status = match err.status() {
                StatusCode::PAYLOAD_TOO_LARGE => StatusCode::PAYLOAD_TOO_LARGE,
                StatusCode::UNSUPPORTED_MEDIA_TYPE => StatusCode::UNSUPPORTED_MEDIA_TYPE,
                _ => StatusCode::BAD_REQUEST,
            };
            return fail(status, INVALID);
        }
    };
    let Some(inquiry) = submission.validate() else {
        return fail(StatusCode::BAD_REQUEST, INVALID);
    };
    match tokio::task::spawn_blocking(move || app.db.record_contact(inquiry, utc_seconds())).await {
        Ok(Ok(true)) => ok(json!({"ok":true})),
        Ok(Ok(false)) => conflict("Contact request ID has already been used."),
        _ => unavailable(),
    }
}

async fn webhook(State(app): State<Arc<App>>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(secret) = &app.webhook_secret else {
        return unavailable();
    };
    let header = headers
        .get("Stripe-Signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let event = match verified_event(secret, header, &body, utc_seconds()) {
        Ok(event) => event,
        Err(_) => {
            return fail(
                StatusCode::BAD_REQUEST,
                "Invalid Stripe webhook signature or scope.",
            );
        }
    };
    if event.kind == "invoice.paid" {
        let Some(invoice) = event.data.object["id"]
            .as_str()
            .filter(|id| stripe_id(id, "in_"))
        else {
            return fail(StatusCode::BAD_REQUEST, "Invalid paid invoice.");
        };
        if app.db.enqueue(invoice).is_err() {
            return unavailable();
        }
    }
    StatusCode::NO_CONTENT.into_response()
}
