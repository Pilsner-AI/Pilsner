#![cfg(unix)]

use pilsner_providers::{
    LaunchRequest, Provider, ProviderError, list_codex_sessions, list_codex_sessions_in_workspaces,
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

fn request(cwd: &Path, mode: &str) -> LaunchRequest {
    let mut req = LaunchRequest::new(Provider::Codex, cwd, "Never send this prompt");
    req.command = Some("python3".into());
    req.args = vec![
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/codex_discovery_fixture.py"
        )
        .into(),
    ];
    req.env.insert("CODEX_DISCOVERY_MODE".into(), mode.into());
    req.timeout = Some(Duration::from_secs(4));
    req
}

fn journal(cwd: &Path) -> String {
    std::fs::read_to_string(cwd.join("discovery.jsonl")).unwrap()
}

#[tokio::test]
async fn list_returns_only_exact_matches_and_never_uses_preview_text() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = list_codex_sessions(request(temp.path(), "normal"), 10)
        .await
        .unwrap();
    assert_eq!(
        sessions
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["same", "unnamed", "later"]
    );
    assert!(sessions.iter().all(|session| session.cwd == temp.path()));
    assert_eq!(sessions[0].title.as_deref(), Some("Visible name"));
    assert_eq!(sessions[0].updated_at, Some(42));
    assert_eq!(sessions[1].title, None);
    assert_eq!(sessions[1].updated_at, None);
    let title = sessions[2].title.as_deref().unwrap();
    assert_eq!(title.len(), 255);
    assert!(title.chars().all(|c| c == '\u{754c}'));
    assert_eq!(sessions[2].updated_at, Some(21));
    assert_eq!(
        journal(temp.path()),
        "initialize\ninitialized\nthread/list\nthread/list\n"
    );
}

#[tokio::test]
async fn list_stops_at_result_or_page_limit() {
    for (mode, limit, pages, expected) in [
        ("normal", 1, 1, 1),
        ("bounded", 4, 8, 0),
        ("many", 200, 4, 200),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let sessions = list_codex_sessions(request(temp.path(), mode), limit)
            .await
            .unwrap();
        assert_eq!(sessions.len(), expected);
        assert_eq!(journal(temp.path()).matches("thread/list").count(), pages);
    }
}

#[tokio::test]
async fn rejects_invalid_requests_and_malformed_pages_without_diagnostics() {
    let temp = tempfile::tempdir().unwrap();
    for limit in [0, 201] {
        assert!(
            list_codex_sessions(request(temp.path(), "normal"), limit)
                .await
                .is_err()
        );
    }
    let mut relative = request(temp.path(), "normal");
    relative.cwd = "relative".into();
    assert!(list_codex_sessions(relative, 1).await.is_err());
    let mut wrong_provider = request(temp.path(), "normal");
    wrong_provider.provider = Provider::Claude;
    assert!(matches!(
        list_codex_sessions(wrong_provider, 1).await,
        Err(ProviderError::Unsupported(_))
    ));
    assert!(!temp.path().join("discovery.jsonl").exists());

    for mode in [
        "cursor-cycle",
        "empty-page",
        "wrong-cwd",
        "bad-cwd",
        "bad-title",
        "bad-time",
        "bad-id",
        "bad-data",
        "oversized",
        "reject",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let error = list_codex_sessions(request(temp.path(), mode), 10)
            .await
            .unwrap_err();
        assert!(
            matches!(error, ProviderError::Protocol(_)),
            "{mode}: {error}"
        );
        assert!(
            !error.to_string().contains("private fixture detail"),
            "{mode}: {error}"
        );
        assert!(
            journal(temp.path())
                .lines()
                .all(|m| matches!(m, "initialize" | "initialized" | "thread/list"))
        );
    }
}

#[tokio::test]
async fn host_scan_uses_one_process_and_only_returns_exact_allowlisted_paths() {
    let temp = tempfile::tempdir().unwrap();
    // Allowlisted paths are only compared as strings; they need not be opened.
    let allowed = [temp.path().join("first"), temp.path().join("second")];
    let sessions =
        list_codex_sessions_in_workspaces(request(temp.path(), "host-allowed"), &allowed, 10)
            .await
            .unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].id, "first");
    assert_eq!(sessions[0].cwd, allowed[0]);
    assert_eq!(sessions[1].id, "second");
    assert_eq!(sessions[1].cwd, allowed[1]);
    assert_eq!(sessions[1].title, None);
    assert_eq!(sessions[1].updated_at, Some(7));
    assert_eq!(
        journal(temp.path()),
        "initialize\ninitialized\nthread/list\nthread/list\n"
    );
}

#[tokio::test]
async fn host_scan_validates_the_whole_allowlist_before_spawning() {
    let temp = tempfile::tempdir().unwrap();
    let req = || request(temp.path(), "host-page-cap");
    for invalid in [
        vec![],
        vec![temp.path().to_owned(); 257],
        vec![temp.path().to_owned(), PathBuf::from("relative")],
        vec![temp.path().join("path\nwith-control")],
        vec![temp.path().join("x".repeat(8193))],
    ] {
        assert!(matches!(
            list_codex_sessions_in_workspaces(req(), &invalid, 1).await,
            Err(ProviderError::Protocol(_))
        ));
    }
    assert!(!temp.path().join("discovery.jsonl").exists());
    let at_max = (0..256)
        .map(|i| temp.path().join(i.to_string()))
        .collect::<Vec<_>>();
    assert!(
        list_codex_sessions_in_workspaces(req(), &at_max, 200)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(journal(temp.path()).matches("thread/list").count(), 8);
    assert_eq!(
        journal(temp.path())
            .lines()
            .filter(|line| *line == "initialize")
            .count(),
        1
    );
}
