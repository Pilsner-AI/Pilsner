#![cfg(unix)]

use axum::{
    Json, Router,
    body::Body,
    extract::Path as AxumPath,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

const WORKSPACE: &str = "wsp_11111111111111111111111111111111";
const TOKEN: &str = "synthetic-worker-attachment-token";
const SIGNATURE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const FILE: &[u8] = b"synthetic-private-content";

const CLI: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, sys
assert "PILSNER_HUB_WORKER_TOKEN" not in os.environ
home = pathlib.Path(sys.argv[2])
args = sys.argv[4:]
ws = "wsp_" + "1" * 32
agent = "agt_" + "2" * 32
if args[:2] == ["--key", (home / "run-id").read_text()]:
    args = args[2:]
assert not any("signature=" in arg or "aaaaaaa" in arg for arg in args)
record = {"id":agent,"workspaceId":ws,"provider":"fixture","status":"idle","sessionId":"fixture","archived":False}
if args[:2] == ["workspace","inspect"]:
    result = {"id":ws,"archived":False,"cwd":str(home)}
elif args[0] == "run":
    (home / "spawned").touch()
    if (home / "no-stage").exists():
        assert args[6:] == ["--", "test prompt"]
    else:
        assert args[6:] == ["--prompt-file", "-"]
        prompt = sys.stdin.read()
        assert prompt.startswith("test prompt\n\nLocal Hub job attachments")
        assert "signature=" not in prompt and "aaaaaaa" not in prompt and "secret-server-name" not in prompt
        file = pathlib.Path(json.loads(prompt.splitlines()[-1][2:]))
        assert file.name.startswith("attachment-") and file.suffix == ".bin"
        assert file.parent.parent == home / "state"
        assert file.stat().st_mode & 0o777 == 0o600 and file.parent.stat().st_mode & 0o777 == 0o700
        assert file.read_bytes() == b"synthetic-private-content"
        receipt = home / "fixture-receipt"
        if (home / "lose").exists() and not receipt.exists():
            receipt.write_text(prompt)
            sys.exit(1)
        if receipt.exists():
            assert receipt.read_text() == prompt
    result = record
elif args[:2] == ["agent","inspect"]:
    result = record
elif args[0] == "logs":
    stage = home / "state"
    if not (home / "no-stage").exists():
        assert list(stage.glob("pilsner-attachment-stage-*/*"))
    result = [{"seq":1,"kind":"completed","agentId":agent,"data":{}}]
else:
    raise AssertionError("unexpected command")
print(json.dumps(result))
"#;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Reclaim,
    Disabled,
    Redirect,
    Oversize,
    Partial,
    WrongOrigin,
    WrongJob,
    Expired,
    Count,
}

async fn run(root: &Path, hub: &str, worker: Uuid, enabled: bool) -> std::process::Output {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_pilsner-hub-connector"));
    command
        .args(["--once", "--hub", hub, "--worker", &worker.to_string()])
        .arg("--state")
        .arg(root.join("state"))
        .arg("--pilsner-home")
        .arg(root)
        .arg("--pilsner")
        .arg(root.join("pilsner"))
        .args([
            "--allow-provider",
            "fixture",
            "--allow-workspace",
            WORKSPACE,
        ])
        .env("PILSNER_HUB_WORKER_TOKEN", TOKEN)
        .kill_on_drop(true);
    if enabled {
        command.arg("--stage-attachments");
    }
    tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .unwrap()
        .unwrap()
}

fn offer(run: Uuid, id: Uuid, origin: &str, case: Case) -> Value {
    let path = format!(
        "/agent-executions/{run}/attachments/{id}?expires={}&signature={SIGNATURE}",
        pilsner_hub::store::now_ms() / 1000 + if case == Case::Expired { -1 } else { 30 }
    );
    json!({"id":id,"filename":"../../secret-server-name",
        "content_type":"application/octet-stream","size":FILE.len(),
        "url":format!("{origin}{path}")})
}

async fn exercise(case: Case) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("pilsner"), CLI).unwrap();
    fs::set_permissions(root.join("pilsner"), fs::Permissions::from_mode(0o700)).unwrap();
    let job = Uuid::new_v4();
    fs::write(root.join("run-id"), job.to_string()).unwrap();
    if case == Case::Reclaim {
        fs::write(root.join("lose"), "").unwrap();
        // Simulate an unclean exit and ensure the next connector cleans it under the lock.
        fs::create_dir(root.join("state")).unwrap();
        fs::set_permissions(root.join("state"), fs::Permissions::from_mode(0o700)).unwrap();
        let stale = root.join("state").join(format!(
            "pilsner-attachment-stage-{}",
            Uuid::new_v4().simple()
        ));
        fs::create_dir(&stale).unwrap();
        fs::write(stale.join("leftover"), b"synthetic stale content").unwrap();
    }
    if case == Case::Disabled {
        fs::write(root.join("no-stage"), "").unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub = format!("http://{}", listener.local_addr().unwrap());
    let actual = if case == Case::WrongJob {
        Uuid::new_v4()
    } else {
        job
    };
    let origin = if case == Case::WrongOrigin {
        "http://127.0.0.1:1"
    } else if case == Case::Reclaim {
        ""
    } else {
        &hub
    };
    let good = Uuid::from_u128(1);
    let bad = Uuid::from_u128(2);
    let attachments: Vec<_> = match case {
        Case::Partial => vec![
            offer(actual, bad, origin, case),
            offer(actual, good, origin, case),
        ],
        Case::Count => (1..6)
            .map(|i| offer(actual, Uuid::from_u128(i), origin, case))
            .collect(),
        _ => vec![offer(actual, good, origin, case)],
    };
    let hits = Arc::new(AtomicUsize::new(0));
    let redirects = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    let forwarded = redirects.clone();
    let app = Router::new()
        .route("/v1/workers/{id}/claim", post(move |headers: HeaderMap| {
            let attachments = attachments.clone();
            async move {
                assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {TOKEN}"));
                Json(json!({"job":{
                    "run_id":job,"workspace":WORKSPACE,"agent":{"provider":"fixture"},
                    "lease_token":"fixture-lease","prompt":"test prompt","attachments":attachments,
                    "deadline_ms":pilsner_hub::store::now_ms()+90_000,
                }}))
            }
        }))
        .route("/v1/workers/{id}/runs/{job}", post(|| async { StatusCode::NO_CONTENT }))
        .route("/never", get(move || {
            let forwarded = forwarded.clone();
            async move { forwarded.fetch_add(1, Ordering::Relaxed); StatusCode::OK }
        }))
        .route("/agent-executions/{job}/attachments/{id}", get(move |
            AxumPath((run, id)): AxumPath<(Uuid, Uuid)>, headers: HeaderMap
        | {
            let observed = observed.clone();
            async move {
                assert_eq!(run, job);
                assert_eq!(headers[header::ACCEPT_ENCODING], "identity");
                assert!(!headers.contains_key(header::AUTHORIZATION));
                observed.fetch_add(1, Ordering::Relaxed);
                match case {
                    Case::Redirect => (StatusCode::FOUND, [(header::LOCATION,"/never")]).into_response(),
                    Case::Oversize => Response::new(Body::from(vec![0; FILE.len()+1])),
                    Case::Partial if id == bad => StatusCode::BAD_GATEWAY.into_response(),
                    _ => Response::new(Body::from(FILE)),
                }
            }
        }));
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    let worker = Uuid::new_v4();
    let iterations = if case == Case::Reclaim { 2 } else { 1 };
    for i in 0..iterations {
        let result = run(root, &hub, worker, case != Case::Disabled).await;
        // A malformed offer is reported as interrupted without launching the CLI.
        let should_succeed = matches!(
            case,
            Case::Disabled | Case::WrongOrigin | Case::WrongJob | Case::Expired | Case::Count
        ) || (case == Case::Reclaim && i == 1);
        assert_eq!(result.status.success(), should_succeed);
        assert_eq!(
            root.join("spawned").exists(),
            matches!(case, Case::Disabled | Case::Reclaim)
        );
        for data in [
            &result.stdout,
            &result.stderr,
            &fs::read(root.join("state").join(format!("{job}.json"))).unwrap_or_default(),
        ] {
            assert!(
                !data
                    .windows(SIGNATURE.len())
                    .any(|item| item == SIGNATURE.as_bytes())
            );
            assert!(!data.windows(FILE.len()).any(|item| item == FILE));
        }
        assert!(!fs::read_dir(root.join("state")).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_str()
                .unwrap()
                .starts_with("pilsner-attachment-stage-")
        }));
    }
    let expected = match case {
        Case::Reclaim | Case::Partial => 2,
        Case::Redirect | Case::Oversize => 1,
        _ => 0,
    };
    assert_eq!(hits.load(Ordering::Relaxed), expected);
    assert_eq!(redirects.load(Ordering::Relaxed), 0);
    server.abort();
}

#[tokio::test]
async fn opted_in_attachments_use_private_files_secure_stdin_and_recover_idempotently() {
    exercise(Case::Reclaim).await;
    exercise(Case::Disabled).await;
}

#[tokio::test]
async fn attachment_staging_refuses_unsafe_or_unavailable_downloads_and_cleans_up() {
    for case in [
        Case::Redirect,
        Case::Oversize,
        Case::Partial,
        Case::WrongOrigin,
        Case::WrongJob,
        Case::Expired,
        Case::Count,
    ] {
        exercise(case).await;
    }
}
