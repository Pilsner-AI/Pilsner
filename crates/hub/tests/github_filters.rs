use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use hmac::{Hmac, KeyInit, Mac};
use pilsner_hub::{
    http::{AppState, GitHubIngress, router},
    model::Trigger,
    store::Store,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-github-filters-bootstrap-token";
const SIGNING: &[u8] = b"synthetic-github-filters-signing-key";

fn yaml(source: &str, filters: &str) -> String {
    format!(
        "name: review\non:\n  {source}:\n    filters: {filters}\nrun:\n  target: {{workspace: fixture}}\n  agent: {{provider: fixture}}\n  prompt: Review this.\n"
    )
}

async fn signed(app: &Router, kind: &str, delivery: &str, raw: Value) -> Value {
    signed_payload(app, kind, delivery, "application/json", &raw.to_string()).await
}

async fn signed_payload(
    app: &Router,
    kind: &str,
    delivery: &str,
    content_type: &str,
    body: &str,
) -> Value {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(SIGNING).unwrap();
    mac.update(body.as_bytes());
    let response = app
        .clone()
        .oneshot(
            Request::post("/integrations/github/events")
                .header(header::CONTENT_TYPE, content_type)
                .header("x-github-event", kind)
                .header("x-github-delivery", delivery)
                .header(
                    "x-hub-signature-256",
                    format!(
                        "sha256={}",
                        base16ct::lower::encode_string(&mac.finalize().into_bytes())
                    ),
                )
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap()).unwrap()
}

#[test]
fn association_filters_validate_the_event_and_git_hub_enum() {
    for (source, filters) in [
        ("github.push", "{author_associations: [MEMBER]}"),
        ("slack.mention", "{author_associations: [MEMBER]}"),
        ("github.issue_created", "{author_associations: []}"),
        ("github.issue_created", "{author_associations: [ADMIN]}"),
    ] {
        assert!(Trigger::parse("review", &yaml(source, filters)).is_err());
    }
    assert!(
        Trigger::parse(
            "review",
            &yaml(
                "github.issue_created",
                "{author_associations: [OWNER, MEMBER]}"
            )
        )
        .is_ok()
    );
}

#[tokio::test]
async fn repository_webhook_form_delivery_correlates_with_one_run_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("hub.sqlite");
    let store = Store::open(&database, BOOTSTRAP).unwrap();
    store.create_org("demo", "Demo").unwrap();
    let trigger = store
        .save_trigger(
            "demo",
            "review",
            &yaml(
                "github.issue_created",
                "{from_users: [fixture], repo: fixtures/project, contains: 'One + two'}",
            ),
            Some(0),
        )
        .unwrap();
    let token = store
        .issue_key("demo", vec!["activity".into()])
        .unwrap()
        .token;
    let make_app = |store| {
        router(AppState {
            store,
            integration: Some(GitHubIngress {
                org: "demo".into(),
                connection: "github".into(),
                secret: SIGNING.into(),
            }),
        })
    };
    let app = make_app(store.clone());
    let ping = json!({"zen":"Keep+small","hook_id":42,"hook":{"type":"Repository","id":42}});
    assert_eq!(
        signed(&app, "ping", "json-ping", ping).await,
        json!({"ignored":true})
    );
    let form = "application/x-www-form-urlencoded; charset=UTF-8";
    assert_eq!(
        signed_payload(&app, "ping", "form-ping", form,
                       "payload=%7B%22zen%22%3A%22Keep%2Bsmall%22%2C%22hook_id%22%3A42%2C%22hook%22%3A%7B%22type%22%3A%22Repository%22%2C%22id%22%3A42%7D%7D").await,
        json!({"ignored":true})
    );
    assert!(store.activity("demo", 20, 0, None).unwrap().runs.is_empty());
    let body = concat!(
        "payload=%7B%22action%22%3A%22opened%22%2C%22repository%22%3A%7B%22full_name%22%3A%22",
        "fixtures%2Fproject%22%7D%2C%22issue%22%3A%7B%22number%22%3A42%2C%22title%22%3A%22",
        "One+%2B+two%22%7D%2C%22sender%22%3A%7B%22login%22%3A%22fixture%22%7D%7D"
    );
    let accepted = signed_payload(&app, "issues", "form-issue", form, body).await;
    let [run_id] = accepted["run_ids"].as_array().unwrap().as_slice() else {
        panic!("expected one run");
    };
    assert_eq!(accepted["duplicate"], false);
    assert_eq!(accepted["disposition"], Value::Null);
    let db = rusqlite::Connection::open(&database).unwrap();
    let title: String = db
        .query_row(
            "SELECT json_extract(request, '$.body') FROM receipts WHERE id=?1",
            [accepted["receipt_id"].as_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(title, "One + two\n");
    drop(db);
    drop(app);
    drop(store);

    let restarted = Store::open(&database, BOOTSTRAP).unwrap();
    let app = make_app(restarted.clone());
    let replay = signed_payload(&app, "issues", "form-issue", form, body).await;
    assert_eq!(replay["duplicate"], true);
    assert_eq!(accepted["receipt_id"], replay["receipt_id"]);
    assert_eq!(accepted["run_ids"], replay["run_ids"]);
    let response = app
        .oneshot(
            Request::get(format!(
                "/v1/organizations/demo/activity/runs/{}",
                run_id.as_str().unwrap()
            ))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let run: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(&run["run_id"], run_id);
    assert_eq!(run["source"], "github.issue_created");
    assert_eq!(run["trigger"], trigger.name);
    assert_eq!(run["revision"], trigger.version);
    assert_eq!(
        restarted.activity("demo", 20, 0, None).unwrap().runs.len(),
        1
    );
}

#[tokio::test]
async fn signed_actor_association_filters_and_receipts_survive_restart() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("hub.sqlite");
    association_journey(|| Store::open(&database, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_signed_association_filters_survive_restart() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    association_journey(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

async fn association_journey(open: impl Fn() -> Store) {
    let app = |store| {
        router(AppState {
            store,
            integration: Some(GitHubIngress {
                org: "demo".into(),
                connection: "fixture".into(),
                secret: SIGNING.into(),
            }),
        })
    };
    let first = open();
    first.create_org("demo", "Demo").unwrap();
    let trigger = yaml(
        "github.issue_comment_created",
        "{author_associations: [MEMBER], from_users: [alice]}",
    );
    first
        .save_trigger("demo", "review", &trigger, Some(0))
        .unwrap();
    let token = first
        .issue_key("demo", vec!["activity".into(), "dispatch".into()])
        .unwrap()
        .token;
    let server = app(first.clone());
    let comment = |sender: &str, author: &str, association: Option<&str>| {
        json!({
            "action":"created","sender":{"login":sender},
            "repository":{"full_name":"fixtures/project"},
            "issue":{"number":1,"user":{"login":"issue-owner"},"author_association":"OWNER"},
            "comment":{"body":"Fixture","user":{"login":author},"author_association":association}
        })
    };
    let by_alice = comment("alice", "alice", Some("MEMBER"));
    let accepted = signed(&server, "issue_comment", "accepted", by_alice.clone()).await;
    assert_eq!(accepted["run_ids"].as_array().unwrap().len(), 1);
    for (id, event) in [
        (
            "different-author",
            comment("alice", "other", Some("MEMBER")),
        ),
        ("wrong-user", comment("bob", "bob", Some("MEMBER"))),
        ("no-association", comment("alice", "alice", None)),
    ] {
        let refused = signed(&server, "issue_comment", id, event).await;
        assert_eq!(refused["disposition"], "trigger_filters_rejected", "{id}");
    }
    let candidate = comment("carol", "carol", Some("COLLABORATOR"));
    let pending = signed(&server, "issue_comment", "later", candidate.clone()).await;
    assert_eq!(pending["disposition"], "trigger_filters_rejected");
    drop(server);
    drop(first);

    let restarted = open();
    restarted
        .save_trigger(
            "demo",
            "review",
            &yaml(
                "github.issue_comment_created",
                "{author_associations: [COLLABORATOR]}",
            ),
            Some(1),
        )
        .unwrap();
    let server = app(restarted.clone());
    let path = format!(
        "/v1/organizations/demo/activity/unmatched/{}/replay",
        pending["receipt_id"].as_str().unwrap()
    );
    let response = server
        .clone()
        .oneshot(
            Request::post(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let replay = signed(&server, "issue_comment", "later", candidate).await;
    assert_eq!(replay["receipt_id"], pending["receipt_id"]);
    assert_eq!(replay["run_ids"], json!([]));
    let duplicate = signed(&server, "issue_comment", "accepted", by_alice).await;
    assert_eq!(duplicate["receipt_id"], accepted["receipt_id"]);
    assert_eq!(duplicate["run_ids"], accepted["run_ids"]);

    let forged = Request::post("/v1/organizations/demo/events").header("authorization",format!("Bearer {token}"))
        .header("content-type","application/json").body(Body::from(json!({
            "delivery_key":"forged",
            "event":{"source":"github.issue_comment_created", "actor":"carol","github_association":"COLLABORATOR"}
        }).to_string())).unwrap();
    assert_eq!(
        server.clone().oneshot(forged).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut empty = comment("dana", "dana", Some("COLLABORATOR"));
    empty["comment"]["body"] =
        json!("An explicit empty user list cannot opt into a wider audience.");
    restarted
        .save_trigger(
            "demo",
            "review",
            &yaml(
                "github.issue_comment_created",
                "{author_associations: [COLLABORATOR], from_users: []}",
            ),
            Some(2),
        )
        .unwrap();
    assert_eq!(
        signed(&server, "issue_comment", "empty-users", empty).await["disposition"],
        "trigger_filters_rejected"
    );
    assert_eq!(
        restarted.activity("demo", 20, 0, None).unwrap().runs.len(),
        2
    );
}
