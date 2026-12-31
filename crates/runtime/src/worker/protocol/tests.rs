use super::*;
use pilsner_domain::worker::WorkerLimits;
use std::path::PathBuf;

const PYTHON: &str = "/usr/bin/python3";
const SCRIPT: &str = "fixture.py";

fn fixture() -> tempfile::TempDir {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join(SCRIPT), include_str!("fixture.py")).unwrap();
    workspace
}

fn fixture_request(kind: WorkerKind, mode: &str) -> WorkerRequest {
    WorkerRequest {
        id: format!("test-{mode}"),
        workspace_id: "test-workspace".into(),
        kind,
        command: PYTHON.into(),
        args: ["-I", "-B", "-S", SCRIPT, mode].map(str::to_owned).into(),
        environment_keys: vec![],
        limits: WorkerLimits {
            wall_clock_ms: 5_000,
            ..WorkerLimits::default()
        },
    }
}

// The embedded, immutable fixture exercises protocol behavior even when the
// workstation's storage namespace cannot create nested worker namespaces.
// Production entry points never spawn a transport without the sandbox.
fn trusted_fixture(workspace: &Path, request: WorkerRequest) -> Session {
    let deadline = Instant::now() + Duration::from_millis(request.limits.wall_clock_ms);
    let child = spawn(
        Command::new(PYTHON)
            .env_clear()
            .current_dir(workspace)
            .args(&request.args),
    )
    .unwrap();
    Session::new(request, child, deadline, || true)
}

async fn check_lsp((mut lsp, initial): (LspSession, Value)) {
    assert_eq!(initial["capabilities"]["hoverProvider"], true);
    lsp.notify(
        "textDocument/didOpen",
        json!({"textDocument": {"uri": "file:///workspace/demo.txt", "text": "caf\u{e9}"} }),
    )
    .unwrap();
    let hover = lsp.request("textDocument/hover", json!({})).await.unwrap();
    assert_eq!(hover["result"]["contents"], "fixture caf\u{e9}");
    assert_eq!(
        lsp.next_notification().await.unwrap()["method"],
        "textDocument/publishDiagnostics"
    );
    let definition = lsp
        .request("textDocument/definition", json!({}))
        .await
        .unwrap();
    assert_eq!(definition["error"]["message"], "fixture error");
    let result = lsp.shutdown().await.unwrap();
    assert_eq!(result.status, "completed", "{}", result.stderr);
    assert_eq!(result.request_id, "test-lsp");
    assert!(result.stdout.is_empty());
}

async fn check_dap((mut dap, capabilities): (DapSession, Value)) {
    assert_eq!(capabilities["supportsConfigurationDoneRequest"], true);
    let threads = dap.request("threads", json!({})).await.unwrap();
    assert_eq!(threads["body"]["threads"][0]["id"], 42);
    let event = dap.next_event().await.unwrap();
    assert_eq!(event["event"], "stopped");
    assert_eq!(event["body"]["threadId"], 42);
    let stack = dap
        .request("stackTrace", json!({"threadId": 42}))
        .await
        .unwrap();
    assert_eq!(stack["body"]["stackFrames"], json!([]));
    let result = dap.disconnect().await.unwrap();
    assert_eq!(result.status, "completed", "{}", result.stderr);
    assert_eq!(result.request_id, "test-dap");
}

#[tokio::test]
async fn interactive_protocol_sessions_with_trusted_fixture() {
    let workspace = fixture();
    let lsp = trusted_fixture(
        workspace.path(),
        fixture_request(WorkerKind::LanguageServer, "lsp"),
    );
    check_lsp(LspSession::initialize(lsp).await.unwrap()).await;
    let dap = trusted_fixture(
        workspace.path(),
        fixture_request(WorkerKind::Debugger, "dap"),
    );
    check_dap(DapSession::initialize(dap, "fixture").await.unwrap()).await;
}

#[tokio::test]
async fn rejects_uncorrelated_responses_and_oversized_protocol_output() {
    let workspace = fixture();
    for mode in ["mismatch", "oversize", "stderr"] {
        let mut request = fixture_request(WorkerKind::LanguageServer, mode);
        request.limits.output_bytes = 512;
        let result = LspSession::initialize(trusted_fixture(workspace.path(), request)).await;
        match (mode, result) {
            ("mismatch", Err(WorkerError::Protocol("worker response did not match request")))
            | ("oversize" | "stderr", Err(WorkerError::OutputLimit)) => {}
            (_, Err(error)) => panic!("unexpected error for {mode}: {error}"),
            (_, Ok(_)) => panic!("accepted invalid {mode} fixture response"),
        }
    }
}

#[tokio::test]
async fn bounds_protocol_frame_count_and_idle_session_lifetime() {
    let workspace = fixture();
    let flooded = trusted_fixture(
        workspace.path(),
        fixture_request(WorkerKind::LanguageServer, "flood"),
    );
    let (mut lsp, _) = LspSession::initialize(flooded).await.unwrap();
    for _ in 1..MAX_PROTOCOL_FRAMES {
        assert_eq!(
            lsp.next_notification().await.unwrap()["method"],
            "window/logMessage"
        );
    }
    assert!(matches!(
        lsp.next_notification().await,
        Err(WorkerError::Protocol("too many output messages"))
    ));

    let mut request = fixture_request(WorkerKind::LanguageServer, "idle");
    request.limits.wall_clock_ms = 500;
    let (mut lsp, _) = LspSession::initialize(trusted_fixture(workspace.path(), request))
        .await
        .unwrap();
    assert!(matches!(
        lsp.next_notification().await,
        Err(WorkerError::TimedOut)
    ));
    assert!(matches!(
        lsp.request("fixture", Value::Null).await,
        Err(WorkerError::Protocol("worker session is closed"))
    ));
}

#[tokio::test]
async fn linux_sandbox_interactive_protocol_sessions() {
    let workspace = fixture();
    let executable = Path::new(PYTHON).canonicalize().unwrap();
    let library: PathBuf = Path::new("/usr/lib").join(executable.file_name().unwrap());
    let program = |kind| {
        WorkerProgram::new(kind, PYTHON)
            .unwrap()
            .with_runtime_mount(&library, &library)
            .unwrap()
    };
    let kind = WorkerKind::LanguageServer;
    let result = LspSession::start(
        &program(kind),
        fixture_request(kind, "lsp"),
        workspace.path(),
    )
    .await;
    match result {
        Ok(initialized) => check_lsp(initialized).await,
        Err(WorkerError::Sandbox(error))
            if std::env::var_os("PILSNER_REQUIRE_WORKER_SANDBOX").is_none() =>
        {
            eprintln!("sandbox unavailable (language fixture did not run): {error}");
            return;
        }
        Err(error) => panic!("expected working Linux language sandbox: {error}"),
    }
    let kind = WorkerKind::Debugger;
    let initialized = DapSession::start(
        &program(kind),
        fixture_request(kind, "dap"),
        workspace.path(),
        "fixture",
    )
    .await
    .unwrap();
    check_dap(initialized).await;
}
