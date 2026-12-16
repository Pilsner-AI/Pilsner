use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use pilsner_billing::{
    Db,
    api::{App, router},
    stripe::{Price, Pricing},
};
use serde_json::{Value, json};
use std::{path::Path, process::Command, sync::Arc};
use tower::ServiceExt;

fn app(path: &Path) -> Router {
    router(Arc::new(App {
        db: Arc::new(Db::open(path).unwrap()),
        stripe: None,
        pricing: Pricing {
            monthly: Price {
                stripe_price: "price_month".into(),
                display: "Fixture monthly".into(),
            },
            annual: Price {
                stripe_price: "price_year".into(),
                display: "Fixture annual".into(),
            },
            max_machines: 40,
            checkout_label: "fixture".into(),
        },
        origin: "https://example.test".parse().unwrap(),
        webhook_secret: None,
        downloads: Vec::new(),
    }))
}

fn submission(sequence: u32) -> Value {
    json!({
        "requestId": format!("2564035a-1b87-4710-ab6f-{sequence:012}"),
        "name": "  Test Contact  ",
        "email": " test+contact@example.test ",
        "topic": "support",
        "message": "  First line\nSecond line.  ",
        "website": ""
    })
}

async fn post(app: &Router, body: &Value) -> (StatusCode, Value) {
    request(app, "POST", "application/json", body.to_string()).await
}

async fn request(app: &Router, method: &str, media: &str, body: String) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri("/api/contact")
                .header(header::CONTENT_TYPE, media)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn contact_is_durable_idempotent_and_recoverable_only_locally() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("billing.sqlite");
    let left = app(&path);
    let right = app(&path);
    let payload = submission(1);
    let success = (StatusCode::OK, json!({"ok":true}));
    let (a, b) = tokio::join!(post(&left, &payload), post(&right, &payload));
    assert_eq!(a, success);
    assert_eq!(b, success);

    let next = submission(2);
    let mut changed = next.clone();
    changed["topic"] = json!("legal");
    let (a, b) = tokio::join!(post(&left, &next), post(&right, &changed));
    assert_eq!(
        [
            a.0.as_u16().min(b.0.as_u16()),
            a.0.as_u16().max(b.0.as_u16())
        ],
        [200, 409]
    );
    drop(left);
    drop(right);

    let reopened = app(&path);
    let mut canonical_equivalent = payload.clone();
    canonical_equivalent["requestId"] =
        json!(payload["requestId"].as_str().unwrap().to_uppercase());
    canonical_equivalent["name"] = json!("Test Contact");
    canonical_equivalent["email"] = json!("test+contact@example.test");
    assert_eq!(post(&reopened, &canonical_equivalent).await, success);
    for (field, value) in [
        ("name", json!("Different Contact")),
        ("email", json!("different@example.test")),
        ("topic", json!("feedback")),
        ("message", json!("A different message.")),
    ] {
        let mut conflict = payload.clone();
        conflict[field] = value;
        assert_eq!(
            post(&reopened, &conflict).await,
            (
                StatusCode::CONFLICT,
                json!({"error":"Contact request ID has already been used."})
            ),
        );
    }
    assert_eq!(
        request(&reopened, "GET", "application/json", String::new())
            .await
            .0,
        StatusCode::METHOD_NOT_ALLOWED,
    );
    let db = Db::open(&path).unwrap();
    assert!(db.sales(0).unwrap().is_empty());

    let recover = |after: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_pilsner-billing"))
            .arg("--db")
            .arg(&path)
            .args(["contacts", "--after", after])
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.status);
        String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let records = recover("0");
    assert_eq!(records.len(), 2);
    assert_eq!(
        records[0],
        json!({
            "id": 1,
            "request_id": payload["requestId"],
            "created_at": records[0]["created_at"],
            "name": "Test Contact",
            "email": "test+contact@example.test",
            "topic": "support",
            "message": "First line\nSecond line."
        })
    );
    assert!(
        records[0]["created_at"]
            .as_i64()
            .is_some_and(|time| time > 0)
    );
    assert_eq!(recover("1"), records[1..]);
    assert!(recover("2").is_empty());
}

#[tokio::test]
async fn rejected_contact_writes_leave_request_id_available() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("billing.sqlite");
    let app = app(&path);
    let payload = submission(1);
    let invalid = json!({"error":"Invalid contact submission."});
    for (field, value) in [
        ("name", json!("  ")),
        ("name", json!("a".repeat(101))),
        ("name", json!("embedded\u{001b}control")),
        ("email", json!("user..dots@example.test")),
        ("email", json!("user@example.-test")),
        ("email", json!(format!("{}@example.test", "e".repeat(65)))),
        (
            "email",
            json!(format!(
                "user@{}.{}.{}.{}",
                "e".repeat(63),
                "e".repeat(63),
                "e".repeat(63),
                "e".repeat(63)
            )),
        ),
        ("topic", json!("unknown")),
        ("message", json!("  Too short  ")),
        ("message", json!("m".repeat(3001))),
        ("message", json!("A control\u{0000} character.")),
        ("website", json!("spam.example.test")),
        ("website", json!(" ")),
        ("requestId", json!("2564035a-1b87-5710-ab6f-000000000001")),
        ("requestId", json!("2564035a-1b87-4710-5b6f-000000000001")),
        ("requestId", json!("not-a-uuid")),
        ("extra", json!("unknown field")),
    ] {
        let mut bad = payload.clone();
        bad[field] = value;
        assert_eq!(
            post(&app, &bad).await,
            (StatusCode::BAD_REQUEST, invalid.clone()),
            "{field}"
        );
    }
    assert_eq!(
        request(&app, "POST", "application/json", "{".into()).await,
        (StatusCode::BAD_REQUEST, invalid.clone()),
    );
    assert_eq!(
        request(&app, "POST", "text/plain", payload.to_string()).await,
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, invalid.clone()),
    );
    assert_eq!(
        request(&app, "POST", "application/json", " ".repeat(64 * 1024)).await,
        (StatusCode::PAYLOAD_TOO_LARGE, invalid),
    );

    let storage = rusqlite::Connection::open(&path).unwrap();
    storage
        .execute_batch(
            "CREATE TRIGGER reject_contact BEFORE INSERT ON contact_inquiries
         BEGIN SELECT RAISE(ABORT, 'synthetic internal failure'); END;",
        )
        .unwrap();
    assert_eq!(
        post(&app, &payload).await,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Service temporarily unavailable."})
        ),
    );
    assert!(Db::open(&path).unwrap().contacts(0).unwrap().is_empty());
    storage
        .execute_batch("DROP TRIGGER reject_contact;")
        .unwrap();

    let mut at_limits = payload;
    at_limits["name"] = json!("\u{1F642}".repeat(100));
    at_limits["message"] = json!("\u{1F642}".repeat(3000));
    assert_eq!(
        post(&app, &at_limits).await,
        (StatusCode::OK, json!({"ok":true}))
    );
    assert_eq!(Db::open(&path).unwrap().contacts(0).unwrap().len(), 1);
}
