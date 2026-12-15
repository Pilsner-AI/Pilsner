use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::Path,
    http::{Request, StatusCode, header},
    routing::{get, post},
};
use ed25519_dalek::{Signer, SigningKey};
use hmac::{Hmac, Mac};
use pilsner_billing::{
    Db,
    api::{App, router},
    stripe::{Client, Price, Pricing},
};
use pilsner_enterprise::{
    Domain,
    http::utc_seconds,
    license::{LicenseTerms, LicenseVerifier},
    signed_envelope, signing_message,
};
use serde_json::{Value, json};
use sha2::Sha256;
use std::{collections::BTreeMap, sync::Arc};
use tower::ServiceExt;
use zeroize::Zeroizing;

const ORG: &str = "fixture-org";
const SECRET: &str = "local-fixture-not-a-stripe-secret";

fn pricing() -> Pricing {
    Pricing {
        monthly: Price {
            stripe_price: "price_month".into(),
            display: "Fixture monthly".into(),
        },
        annual: Price {
            stripe_price: "price_year".into(),
            display: "Fixture annual".into(),
        },
        max_machines: 40,
        checkout_label: "pilsner-fixture-YktreMpr".into(),
    }
}

async fn request(
    app: &Router,
    method: &str,
    path: &str,
    key: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(value) = key {
        req = req.header(header::AUTHORIZATION, format!("Bearer {value}"));
    }
    if body.is_some() {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    let response = app
        .clone()
        .oneshot(
            req.body(
                body.map(|value| Body::from(value.to_string()))
                    .unwrap_or_default(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 512 * 1024).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn webhook(app: &Router, invoice: &str, now: i64, mode: bool, spoof: bool) -> StatusCode {
    let body = json!({"id":"evt_fixture","type":"invoice.paid","livemode":mode,"data":{"object":{"id":invoice}}}).to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(format!("{now}.{body}").as_bytes());
    let signature: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let signature = if spoof { "0".repeat(64) } else { signature };
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/stripe/webhook")
                .header("Stripe-Signature", format!("t={now},v1={signature}"))
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn checkout_webhook_and_invoice_reconciliation_conserve_paid_terms() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Arc::new(Db::open(&tmp.path().join("billing.sqlite")).unwrap());
    let key = db.create_account(ORG).unwrap();
    let other = db.create_account("other").unwrap();
    let now = utc_seconds();
    let attempt = db
        .checkout_attempt(ORG, pilsner_billing::Interval::Annual, 2, now)
        .unwrap();
    let capture = attempt.reference.clone();
    let captured_checkout_idempotency = capture.clone();
    let first_end = now + 3600;
    let next_end = first_end + 7200;
    let fixture = Router::new()
        .route("/v1/checkout/sessions", post(move |headers: axum::http::HeaderMap, body: String| {
            let captured_checkout_idempotency = captured_checkout_idempotency.clone();
            async move {
                assert_eq!(headers["stripe-version"],"2026-07-29.dahlia");
                assert_eq!(headers["idempotency-key"], &captured_checkout_idempotency);
                let form: BTreeMap<_,_> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
                assert_eq!(form["mode"],"subscription");
                assert_eq!(form["line_items[0][price]"],"price_year");
                assert_eq!(form["line_items[0][quantity]"],"2");
                assert_eq!(form["subscription_data[metadata][pilsner_organization]"],ORG);
                assert!(form.get("payment_method_types").is_none() && form.get("automatic_tax[enabled]").is_none());
                Json(json!({"id":"cs_test_fixture","status":"open","url":"https://checkout.stripe.com/c/pay/fixture","livemode":false}))
            }
        }))
        .route("/v1/checkout/sessions/cs_test_fixture", get(|| async {
            Json(json!({"id":"cs_test_fixture","status":"open","url":"https://checkout.stripe.com/c/pay/fixture","livemode":false}))
        }))
        .route("/v1/invoices/{id}", get(move |Path(id): Path<String>| {
            let capture = capture.clone();
            async move {
                let paid_at = if id == "in_initial" {now} else if id == "in_increase" {now+30} else if id == "in_early" {now+40} else {now-100};
                let reason = if id == "in_initial" { "subscription_create" } else if id == "in_increase" { "subscription_update" } else { "subscription_cycle" };
                Json(json!({"id":id,"livemode":false,"status":"paid","billing_reason":reason,
                  "customer":"cus_fixture","status_transitions":{"paid_at":paid_at},"parent":{"subscription_details":{
                    "subscription":"sub_fixture","metadata":{"pilsner_organization":ORG,"pilsner_attempt":capture}
                  }}}))
            }
        }))
        .route("/v1/invoices/{id}/lines", get(move |Path(id): Path<String>| async move {
            let end = if id == "in_early" { next_end } else if id == "in_stale" { now+3500 } else { first_end };
            let start = if id == "in_early" { first_end } else { now-200 };
            let seats = if id == "in_increase" { 3 } else if id == "in_stale" { 1 } else { 2 };
            Json(json!({"has_more":false,"data":[{"amount":5000,"quantity":seats,
               "period":{"start":start,"end":end},"parent":{"subscription_item_details":{
                "proration":id=="in_increase","subscription_item":"si_fixture"}},
               "pricing":{"price_details":{"price":"price_year"}}}]}))
        }))
        .route("/v1/billing_portal/sessions", post(|body: String| async move {
            let form: BTreeMap<_,_> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
            assert_eq!(form["customer"],"cus_fixture");
            Json(json!({"url":"https://billing.stripe.com/p/session/fixture"}))
        }))
        .route("/v1/subscriptions/sub_fixture", get(|| async {
            Json(json!({"id":"sub_fixture","customer":"cus_fixture","livemode":false,"items":{"data":[{"id":"si_fixture","quantity":2}]}}))
        }).post(|headers: axum::http::HeaderMap, body: String| async move {
            assert!(headers.get("idempotency-key").is_some());
            let form: BTreeMap<_,_> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
            assert_eq!(form["items[0][id]"],"si_fixture");
            assert_eq!(form["items[0][quantity]"],"3");
            assert_eq!(form["proration_behavior"],"always_invoice");
            assert_eq!(form["payment_behavior"],"pending_if_incomplete");
            Json(json!({"id":"sub_fixture","livemode":false,"pending_update":{"expires_at":123}}))
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let server = tokio::spawn(async { axum::serve(listener, fixture).await.unwrap() });
    let app = Arc::new(App {
        db: db.clone(),
        stripe: Some(Client::test_fixture(endpoint).unwrap()),
        pricing: pricing(),
        origin: "https://pilsner.invalid/".parse().unwrap(),
        webhook_secret: Some(Zeroizing::new(SECRET.into())),
        downloads: Vec::new(),
    });
    let routes = router(app.clone());
    let purchase = json!({"interval":"annual","quantity":2});
    let expected = json!({"url":"https://checkout.stripe.com/c/pay/fixture"});
    assert_eq!(
        request(
            &routes,
            "POST",
            "/api/checkout",
            Some(&key),
            Some(purchase.clone())
        )
        .await,
        (StatusCode::OK, expected.clone())
    );
    assert_eq!(
        request(&routes, "POST", "/api/checkout", Some(&key), Some(purchase)).await,
        (StatusCode::OK, expected)
    );
    assert_eq!(
        request(&routes, "GET", "/api/account/license", Some(&key), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        webhook(&routes, "in_initial", now, false, true).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        webhook(&routes, "in_initial", now - 600, false, false).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        webhook(&routes, "in_initial", now, true, false).await,
        StatusCode::BAD_REQUEST
    );
    for _ in 0..2 {
        assert_eq!(
            webhook(&routes, "in_initial", now, false, false).await,
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(db.pending().unwrap(), ["in_initial"]);
    let stripe = app.stripe.as_ref().unwrap();
    stripe
        .reconcile(&db, &app.pricing, "in_initial")
        .await
        .unwrap();
    stripe
        .reconcile(&db, &app.pricing, "in_initial")
        .await
        .unwrap();
    assert!(db.pending().unwrap().is_empty());
    assert_eq!(db.receipt(ORG).unwrap().unwrap().quantity, 2);
    let signing_key = SigningKey::from_bytes(&[31; 32]);
    let verifier = LicenseVerifier::new(BTreeMap::from([(
        "fixture".into(),
        signing_key.verifying_key().to_bytes(),
    )]))
    .unwrap();
    let sign = |quantity| {
        let terms = LicenseTerms {
            schema: 1,
            license_id: format!("license_{ORG}"),
            organization_id: ORG.into(),
            revision: 1,
            not_before: now,
            expires_at: first_end,
            max_machines: quantity,
            machine_ids: Default::default(),
            revoked: false,
        };
        let bytes = serde_json::to_vec(&terms).unwrap();
        let signature = signing_key
            .sign(&signing_message(Domain::License, "fixture", &bytes).unwrap())
            .to_bytes();
        signed_envelope("fixture", &bytes, &signature).unwrap()
    };
    assert!(db.import(ORG, &sign(5), &verifier).is_err());
    assert!(db.import("other", &sign(2), &verifier).is_err());
    db.import(ORG, &sign(2), &verifier).unwrap();
    db.import(ORG, &sign(2), &verifier).unwrap();
    assert!(db.account(ORG).unwrap().license_current);
    assert_eq!(
        request(&routes, "GET", "/api/account/license", Some(&key), None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        request(&routes, "GET", "/api/account/license", Some(&other), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&routes, "GET", "/api/account", Some(&other), None)
            .await
            .1["paid_machines"],
        Value::Null
    );
    assert_eq!(
        request(&routes, "POST", "/api/portal", Some(&key), Some(json!({})))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            &routes,
            "POST",
            "/api/quantity",
            Some(&key),
            Some(json!({"quantity":3}))
        )
        .await
        .1["status"],
        "waiting_for_payment"
    );
    assert_eq!(db.receipt(ORG).unwrap().unwrap().quantity, 2);
    for invoice in ["in_increase", "in_early", "in_stale"] {
        assert_eq!(
            webhook(&routes, invoice, now, false, false).await,
            StatusCode::NO_CONTENT
        );
        stripe.reconcile(&db, &app.pricing, invoice).await.unwrap();
        let receipt = db.receipt(ORG).unwrap().unwrap();
        if invoice == "in_increase" {
            assert_eq!((receipt.quantity, receipt.expires_at), (3, first_end));
        } else {
            assert_eq!((receipt.quantity, receipt.expires_at), (2, next_end));
        }
    }
    let reopened = Db::open(&tmp.path().join("billing.sqlite")).unwrap();
    assert_eq!(
        reopened.receipt(ORG).unwrap().unwrap().invoice_id,
        "in_early"
    );
    assert!(reopened.pending().unwrap().is_empty());
    assert!(!reopened.account(ORG).unwrap().license_current);
    server.abort();
}
