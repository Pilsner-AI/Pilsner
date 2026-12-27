#![cfg(unix)]

use pilsner_providers::{LaunchRequest, Provider, ProviderEvent, launch};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tempfile::TempDir;
use tokio::time::timeout;

const TOKEN: &str = "fixture-bearer-http-mcp";
const URL: &str = "https://fixture.invalid/mcp";

fn fixture(provider: Provider, home: &Path, scenario: &str) -> LaunchRequest {
    let mut request = LaunchRequest::new(provider, home, "fixture prompt");
    request.command = Some("python3".into());
    request.args = vec![
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/mcp_fixture.py").into(),
        provider.id().into(),
        scenario.into(),
    ];
    request.timeout = Some(Duration::from_secs(8));
    if matches!(scenario, "load" | "resume") {
        request.session_id = Some("native-session".into());
    }
    let transport = if matches!(scenario, "sse" | "no-sse") {
        "sse"
    } else {
        "http"
    };
    request.mcp_servers = Some(json!({
        "hub": {"type":transport,"url":URL,"headers":{"Authorization":format!("Bearer {TOKEN}"),"X-Fixture":"test-header"}},
        "local": {"type":"stdio","command":"fixture-mcp-command","args":["hello"],"env":{"DEMO":"fixture-value"}},
    }));
    request
}

async fn events(request: LaunchRequest) -> Vec<ProviderEvent> {
    let mut run = launch(request).await.unwrap();
    timeout(Duration::from_secs(12), async {
        let mut events = Vec::new();
        while let Some(event) = run.events.recv().await {
            let terminal = event.is_terminal();
            let debug = format!("{event:?}");
            assert!(
                !debug.contains(TOKEN) && !debug.contains(URL),
                "credential leaked"
            );
            assert!(
                !debug.contains("private stderr diagnostic"),
                "private stderr escaped"
            );
            events.push(event);
            if terminal {
                break;
            }
        }
        events
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn native_mcp_wire_preserves_stdio_and_sends_http_headers_in_private_requests() {
    use Provider::{Acp, Claude, Codex};
    for (provider, scenario, method) in [
        (Codex, "new", "thread/start"),
        (Codex, "resume", "thread/resume"),
        (Claude, "new", "mcp_set_servers"),
        (Claude, "resume", "mcp_set_servers"),
        (Claude, "sse", "mcp_set_servers"),
        (Acp, "new", "session/new"),
        (Acp, "load", "session/load"),
        (Acp, "resume", "session/resume"),
        (Acp, "sse", "session/new"),
    ] {
        let home = TempDir::new().unwrap();
        let result = events(fixture(provider, home.path(), scenario)).await;
        assert_eq!(result.last(), Some(&ProviderEvent::Completed), "{result:?}");
        assert_eq!(
            std::fs::read_to_string(home.path().join("received")).unwrap(),
            method
        );
        assert!(
            result.iter().any(|event| {
                matches!(event, ProviderEvent::Native { payload, .. }
                if payload.to_string().contains("credential [redacted]"))
            }),
            "{provider:?} {scenario}"
        );
    }
}

#[tokio::test]
async fn absent_transports_and_native_rejection_are_actionable_without_exposing_settings() {
    for (scenario, name) in [
        ("no-http", "HTTP"),
        ("unknown-http", "HTTP"),
        ("no-sse", "SSE"),
    ] {
        let home = TempDir::new().unwrap();
        let result = events(fixture(Provider::Acp, home.path(), scenario)).await;
        assert!(
            matches!(result.last(), Some(ProviderEvent::Failed {message})
            if message.contains(&format!("ACP {name} MCP")) && message.contains("remove")),
            "{result:?}"
        );
        assert!(home.path().join("spawned").exists());
        assert!(!home.path().join("received").exists());
        assert!(!home.path().join("unexpected-session").exists());
    }
    for provider in [Provider::Codex, Provider::Acp] {
        let home = TempDir::new().unwrap();
        let result = events(fixture(provider, home.path(), "reject")).await;
        assert!(
            matches!(result.last(), Some(ProviderEvent::Failed {message})
            if message.contains("check the MCP server settings and endpoint")),
            "{result:?}"
        );
        assert!(home.path().join("received").exists());
    }
}

#[tokio::test]
async fn invalid_http_settings_and_unsupported_adapters_fail_before_spawn() {
    let home = TempDir::new().unwrap();
    let attempt = |provider, hub: Option<Value>| {
        let mut request = fixture(provider, home.path(), "new");
        if let Some(hub) = hub {
            request.mcp_servers = Some(json!({"hub":hub}));
        }
        request
    };
    for (provider, hub, error) in [
        (
            Provider::Pi,
            None,
            "choose Codex, Claude Code or an ACP provider",
        ),
        (
            Provider::Codex,
            Some(json!({"type":"sse","url":URL})),
            "streamable HTTP",
        ),
        (
            Provider::Codex,
            Some(json!({"type":"http","url":"http://127.0.0.1.example.test/mcp"})),
            "loopback URL",
        ),
        (
            Provider::Codex,
            Some(json!({"type":"http","url":format!("https://{TOKEN}@fixture.invalid/mcp")})),
            "without credentials",
        ),
        (
            Provider::Acp,
            Some(
                json!({"type":"http","url":URL,"headers":{"Authorization":format!("{TOKEN}\r\nInjected: x")}}),
            ),
            "invalid HTTP headers",
        ),
        (
            Provider::Acp,
            Some(
                json!({"type":"http","url":URL,"headers":{"Authorization":TOKEN,"authorization":TOKEN}}),
            ),
            "invalid HTTP headers",
        ),
        (
            Provider::Acp,
            Some(json!({"type":"http","url":URL,"headers":{"Authorization":["invalid"]}})),
            "invalid HTTP headers",
        ),
        (
            Provider::Acp,
            Some(json!({"type":"http","url":URL,"args":[TOKEN]})),
            "unexpected HTTP",
        ),
    ] {
        let outcome = launch(attempt(provider, hub))
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(
            outcome.contains(error) && !outcome.contains(TOKEN),
            "{outcome}"
        );
        assert!(!home.path().join("spawned").exists());
    }
}

#[tokio::test]
async fn claude_withholds_prompt_on_failed_incomplete_or_unconfirmed_server_setup() {
    for scenario in ["reject", "missing", "duplicate", "partial", "unconfirmed"] {
        let home = TempDir::new().unwrap();
        let result = events(fixture(Provider::Claude, home.path(), scenario)).await;
        assert!(
            matches!(result.last(), Some(ProviderEvent::Failed { message })
            if message.contains("Claude Code")),
            "{scenario}: {result:?}"
        );
        assert!(home.path().join("received").exists());
        assert!(!home.path().join("unexpected-prompt").exists());
    }
    let home = TempDir::new().unwrap();
    for conflict in ["--mcp-config=overlap.json", "--sdk-url", "--remote"] {
        let mut request = fixture(Provider::Claude, home.path(), "new");
        request.args.push(conflict.into());
        assert!(
            launch(request)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("conflicting startup")
        );
    }
    assert!(!home.path().join("spawned").exists());
}
