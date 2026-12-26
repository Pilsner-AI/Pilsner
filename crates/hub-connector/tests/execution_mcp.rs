#![cfg(unix)]

use axum::{
    Json, Router,
    body::Bytes,
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use pilsner_hub::store::now_ms;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, time::timeout};
use uuid::Uuid;

const WORKSPACE: &str = "wsp_11111111111111111111111111111111";
const WORKER_TOKEN: &str = "synthetic-execution-worker-token";
const LEASE_TOKEN: &str = "synthetic-execution-lease-token";
const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BAD_TOKEN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const LABEL: &str = "fixture-private-selected-output";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Case {
    LostAck,
    InvalidOutput,
    Ambiguous,
    WrongToken,
    WrongPath,
}

#[derive(Default)]
struct Observed {
    methods: Vec<String>,
    finish: Vec<Bytes>,
    reports: Vec<String>,
}

async fn poll(root: &Path, hub: &str, worker: &str, session: bool) -> std::process::Output {
    timeout(
        Duration::from_secs(30),
        Command::new(env!("CARGO_BIN_EXE_pilsner-hub-connector"))
            .args([
                "--once",
                if session {
                    "--finish-session-mcp"
                } else {
                    "--finish-execution-mcp"
                },
                "--hub",
                hub,
                "--worker",
                worker,
            ])
            .arg("--state")
            .arg(root.join("state"))
            .arg("--pilsner-home")
            .arg(root)
            .arg("--pilsner")
            .arg(root.join("pilsner"))
            .args([
                "--allow-workspace",
                WORKSPACE,
                "--allow-provider",
                "fixture",
            ])
            .env("PILSNER_HUB_WORKER_TOKEN", WORKER_TOKEN)
            .env("PILSNER_HOST", "must-not-reach-cli")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("connector process timed out")
    .unwrap()
}

fn mcp(
    case: Case,
    header: HeaderMap,
    body: Bytes,
    schema: &Value,
    observed: &Mutex<Observed>,
    execution: Option<Uuid>,
) -> Response {
    let expected_token = if case == Case::WrongToken {
        BAD_TOKEN
    } else {
        TOKEN
    };
    assert!(
        header
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            == Some(&format!("Bearer {expected_token}")),
        "wrong MCP bearer"
    );
    let message: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(message["jsonrpc"], "2.0");
    let method = message["method"].as_str().unwrap();
    let mut observed = observed.lock().unwrap();
    observed.methods.push(method.into());
    if case == Case::WrongToken {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let id = &message["id"];
    let result = match method {
        "initialize" => {
            assert_eq!(id, 1);
            assert_eq!(message["params"]["protocolVersion"], "2025-11-25");
            assert!(message["params"]["clientInfo"]["name"].is_string());
            json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},
                "serverInfo":{"name":"pilsner-hub-execution","version":"1.0.0"}})
        }
        "notifications/initialized" => {
            assert!(message.get("id").is_none());
            return StatusCode::ACCEPTED.into_response();
        }
        "tools/list" => {
            assert_eq!(id, 2);
            let mut output = schema.clone();
            output["$id"] = json!("urn:paseo:hub:finish-execution-output");
            let mut input = json!({"type":"object","additionalProperties":false,
                "required":["output"],"properties":{"output":output}});
            if execution.is_some() {
                input["required"] = json!(["output", "executionId"]);
                input["properties"]["executionId"] = json!({
                    "type":"string","format":"uuid",
                    "description":"Execution ID supplied with the request prompt.",
                });
            }
            json!({"tools":[{"name":"finish_execution","description":"Finish the synthetic step",
                "inputSchema":input}]})
        }
        "tools/call" => {
            assert_eq!(id, 3);
            assert_eq!(message["params"]["name"], "finish_execution");
            let mut expected = json!({"output":{"selected":LABEL}});
            if let Some(id) = execution {
                expected["executionId"] = json!(id);
            }
            assert_eq!(message["params"]["arguments"], expected);
            assert!(
                observed.reports.iter().any(|status| status == "running"),
                "finish requested before lease preflight"
            );
            observed.finish.push(body.clone());
            match case {
                Case::LostAck if observed.finish.len() == 1 => {
                    // The mocked Hub accepted the output but the gateway lost its acknowledgement.
                    return StatusCode::BAD_GATEWAY.into_response();
                }
                Case::InvalidOutput => json!({
                    "content":[{"type":"text","text":"Invalid output"}],
                    "isError":true,"_meta":{"pilsnerError":"invalid_output"},
                }),
                Case::Ambiguous => json!({
                    "content":[{"type":"text","text":"Completion could not be confirmed"}],
                    "isError":true,
                }),
                _ => json!({"content":[{"type":"text","text":"Execution finished"}]}),
            }
        }
        _ => panic!("unexpected MCP method"),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}

fn verify_redacted(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    for token in [TOKEN, BAD_TOKEN, WORKER_TOKEN, LEASE_TOKEN] {
        assert!(
            !text.contains(token),
            "connector exposed a synthetic bearer or lease"
        );
    }
    assert!(
        !text.contains(LABEL),
        "connector exposed private step output"
    );
}

async fn exercise(case: Case, session: bool) {
    let root = tempfile::tempdir().unwrap();
    let fake = root.path().join("pilsner");
    fs::write(&fake, include_str!("fake-pilsner.py")).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let schema = json!({"type":"object","properties":{"selected":{"type":"string"}},
                        "required":["selected"],"additionalProperties":false});
    fs::write(
        root.path().join("step-output.json"),
        json!({"schema":schema,"loseCreate":false,"trackCreate":true,"events":[
            ["user_message",{"text":"test"}],
            ["text_delta",{"text":json!({"selected":LABEL}).to_string()}],
            ["completed",{}]
        ]})
        .to_string(),
    )
    .unwrap();
    let worker = Uuid::new_v4().to_string();
    let run = Uuid::new_v4();
    let execution_path = format!("/agent-executions/{run}/mcp");
    let (path, bad_path, offer_name) = if session {
        (
            format!("/agent-sessions/{}/mcp", Uuid::new_v4()),
            execution_path,
            "session_mcp",
        )
    } else {
        (
            execution_path,
            format!("/agent-executions/{}/mcp", Uuid::new_v4()),
            "execution_mcp",
        )
    };
    let mut job = json!({"job":{
        "run_id":run,"lease_token":LEASE_TOKEN,"workspace":WORKSPACE,
        "agent":{"provider":"fixture"},"agent_id":null,
        "output_schema":schema,"prompt":"test","deadline_ms":now_ms()+60_000
    }});
    job["job"][offer_name] = json!({"path":if case == Case::WrongPath {&bad_path} else {&path},
        "token":if case == Case::WrongToken {BAD_TOKEN} else {TOKEN}});
    let observed = Arc::new(Mutex::new(Observed::default()));
    let report_sink = observed.clone();
    let mcp_sink = observed.clone();
    let app = Router::new()
        .route(
            "/v1/workers/{id}/claim",
            post(move |req: Request| {
                let job = job.clone();
                async move {
                    for header in [
                        "x-pilsner-project-binding",
                        "x-pilsner-step-output",
                        if session {
                            "x-pilsner-session-mcp"
                        } else {
                            "x-pilsner-execution-mcp"
                        },
                    ] {
                        assert_eq!(req.headers()[header], "1");
                    }
                    assert!(
                        req.headers()["authorization"] == format!("Bearer {WORKER_TOKEN}"),
                        "wrong worker bearer on claim"
                    );
                    Json(job)
                }
            }),
        )
        .route(
            "/v1/workers/{id}/runs/{run}",
            post(move |headers: HeaderMap, Json(report): Json<Value>| {
                let sink = report_sink.clone();
                async move {
                    assert!(
                        headers["authorization"] == format!("Bearer {WORKER_TOKEN}"),
                        "wrong worker bearer on report"
                    );
                    assert!(report["lease_token"] == LEASE_TOKEN, "wrong report lease");
                    assert_eq!(
                        report["session_available"], false,
                        "a failed or running job cannot advertise a reusable session"
                    );
                    // A successful or ambiguous MCP call must never fall back to a second completion path.
                    assert!(
                        report["output"].is_null(),
                        "MCP step output was sent as a worker report"
                    );
                    sink.lock()
                        .unwrap()
                        .reports
                        .push(report["status"].as_str().unwrap().into());
                    StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            &path,
            post(move |headers: HeaderMap, body: Bytes| {
                let schema = schema.clone();
                let sink = mcp_sink.clone();
                async move { mcp(case, headers, body, &schema, &sink, session.then_some(run)) }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(axum::serve(listener, app).into_future());

    let output = poll(root.path(), &url, &worker, session).await;
    verify_redacted(&output.stdout);
    verify_redacted(&output.stderr);
    let log = root.path().join("create-attempts");
    let journal = root.path().join("state").join(format!("{run}.json"));
    if journal.exists() {
        verify_redacted(&fs::read(&journal).unwrap());
    }
    let observed = observed.lock().unwrap();
    let terminal: Vec<_> = observed
        .reports
        .iter()
        .filter(|status| *status != "running")
        .collect();
    match case {
        Case::LostAck => {
            assert!(
                output.status.success(),
                "connector failed recovered acknowledgement"
            );
            assert_eq!(
                observed.methods,
                [
                    "initialize",
                    "notifications/initialized",
                    "tools/list",
                    "tools/call",
                    "tools/call"
                ]
            );
            assert_eq!(observed.finish.len(), 2);
            assert!(
                observed.finish[0] == observed.finish[1],
                "retry changed request body or correlation ID"
            );
            assert!(terminal.is_empty());
        }
        Case::InvalidOutput => {
            assert!(
                output.status.success(),
                "definitive rejection was not reported"
            );
            assert_eq!(observed.finish.len(), 1);
            assert_eq!(terminal, ["failed"]);
        }
        Case::Ambiguous => {
            assert!(
                !output.status.success(),
                "ambiguous completion was acknowledged as success"
            );
            assert_eq!(observed.finish.len(), 1);
            assert!(terminal.is_empty());
        }
        Case::WrongToken => {
            assert!(!output.status.success(), "bad MCP token was accepted");
            assert_eq!(observed.methods, ["initialize"]);
            assert!(terminal.is_empty());
        }
        Case::WrongPath => {
            assert!(observed.methods.is_empty());
            assert!(!log.exists(), "invalid path reached local agent creation");
            assert!(terminal.iter().all(|status| status.as_str() != "succeeded"));
        }
    }
    if matches!(case, Case::LostAck | Case::InvalidOutput | Case::Ambiguous) {
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);
        assert!(journal.exists());
    }
    server.abort();
}

#[tokio::test]
async fn finish_execution_retries_only_a_lost_ack_without_recreating_the_agent() {
    exercise(Case::LostAck, false).await;
}

#[tokio::test]
async fn finish_execution_reports_only_definite_invalid_output_as_failed() {
    exercise(Case::InvalidOutput, false).await;
    exercise(Case::Ambiguous, false).await;
}

#[tokio::test]
async fn finish_execution_refuses_bad_capability_token_or_path() {
    exercise(Case::WrongToken, false).await;
    exercise(Case::WrongPath, false).await;
}

#[tokio::test]
async fn session_mcp_retries_bound_finish_and_rejects_mismatched_offers() {
    exercise(Case::LostAck, true).await;
    exercise(Case::InvalidOutput, true).await;
    exercise(Case::Ambiguous, true).await;
    exercise(Case::WrongToken, true).await;
    exercise(Case::WrongPath, true).await;
}
