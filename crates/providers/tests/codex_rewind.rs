use pilsner_providers::{
    CodexHistoryTurn, CodexRewindEvidence, CodexRewindOutcome, LaunchRequest, Provider,
    read_codex_history, rewind_codex, verify_codex_source,
};
use serde_json::Value;
use std::{path::Path, time::Duration};

fn fixture(mode: &str, temp: &Path) -> LaunchRequest {
    let mut request = LaunchRequest::new(Provider::Codex, temp, "must never be sent");
    request.session_id = Some("fixture-original".into());
    request.command = Some("python3".into());
    request.args = vec![
        "-B".into(),
        format!(
            "{}/tests/codex_rewind_fixture.py",
            env!("CARGO_MANIFEST_DIR")
        ),
    ];
    request
        .env
        .insert("CODEX_REWIND_FIXTURE_MODE".into(), mode.into());
    request.env.insert(
        "CODEX_REWIND_FIXTURE_LOG".into(),
        temp.join("requests.jsonl").to_string_lossy().into_owned(),
    );
    request.timeout = Some(Duration::from_secs(10));
    request
}

fn requests(temp: &Path) -> Vec<Value> {
    std::fs::read_to_string(temp.join("requests.jsonl"))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

#[tokio::test]
async fn confirms_native_prefix_using_legacy_and_modern_wires() {
    for mode in ["legacy", "new", "paginated"] {
        let dir = tempfile::tempdir().unwrap();
        let mut request = fixture(mode, dir.path());
        if mode == "new" {
            request.codex_service_tier = Some("priority".into());
        }
        assert_eq!(
            rewind_codex(request, 2, Some(3)).await,
            CodexRewindOutcome::Confirmed(CodexRewindEvidence {
                original_thread_id: "fixture-original".into(),
                thread_id: "fixture-fork".into(),
                turns_before: 3,
                turns_after: 1
            })
        );
        let records = requests(dir.path());
        let writes: Vec<_> = records
            .iter()
            .filter(|msg| msg["method"] == "thread/fork" || msg["method"] == "thread/rollback")
            .collect();
        assert_eq!(writes[0]["params"]["threadId"], "fixture-original");
        assert_eq!(
            writes[0]["params"]["serviceTier"].as_str(),
            (mode == "new").then_some("priority")
        );
        if mode == "legacy" {
            assert_eq!(writes.len(), 2);
            assert_eq!(
                writes[1]["params"],
                serde_json::json!({"threadId":"fixture-fork","numTurns":2})
            );
        } else {
            assert_eq!(writes.len(), 1);
            assert_eq!(writes[0]["params"]["beforeTurnId"], "turn-2");
        }
        assert!(!records.iter().any(|msg| msg["method"] == "turn/start"));
    }
}

#[tokio::test]
async fn rejects_stale_counts_and_active_native_threads_without_writing() {
    for (mode, expected) in [("legacy", 4), ("active", 3)] {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            rewind_codex(fixture(mode, dir.path()), 1, Some(expected)).await,
            CodexRewindOutcome::NoEffect { .. }
        ));
        assert!(
            !requests(dir.path())
                .iter()
                .any(|msg| msg["method"] == "thread/fork")
        );
    }
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        rewind_codex(fixture("legacy", dir.path()), 0, Some(3)).await,
        CodexRewindOutcome::NoEffect { .. }
    ));
    assert!(!dir.path().join("requests.jsonl").exists());
}

#[tokio::test]
async fn never_retries_a_write_after_disconnect_or_wrong_evidence() {
    for mode in ["disconnect", "reject", "wrong-prefix", "wrong-parent"] {
        let dir = tempfile::tempdir().unwrap();
        let outcome = rewind_codex(fixture(mode, dir.path()), 1, None).await;
        assert!(
            if mode == "reject" {
                matches!(outcome, CodexRewindOutcome::NoEffect { .. })
            } else {
                matches!(outcome, CodexRewindOutcome::Unknown { .. })
            },
            "{mode}: {outcome:?}"
        );
        let records = requests(dir.path());
        assert_eq!(
            records
                .iter()
                .filter(|msg| msg["method"] == "thread/fork")
                .count(),
            1
        );
        let rollbacks: Vec<_> = records
            .iter()
            .filter(|msg| msg["method"] == "thread/rollback")
            .collect();
        assert_eq!(rollbacks.len(), usize::from(mode == "wrong-prefix"));
        assert!(
            rollbacks
                .iter()
                .all(|msg| msg["params"]["threadId"] == "fixture-fork")
        );
    }
}

#[tokio::test]
async fn reconcile_verifies_original_by_read_only_requests() {
    let dir = tempfile::tempdir().unwrap();
    verify_codex_source(fixture("legacy", dir.path()), 3)
        .await
        .unwrap();
    assert!(
        verify_codex_source(fixture("legacy", dir.path()), 2)
            .await
            .is_err()
    );
    assert!(requests(dir.path()).iter().all(|msg| {
        ["initialize", "initialized", "thread/read"]
            .iter()
            .any(|allowed| msg["method"] == *allowed)
    }));
}

#[tokio::test]
async fn resolves_custom_instructions_before_fork_and_does_not_write_on_config_error() {
    for mode in ["custom", "custom-config-error"] {
        let dir = tempfile::tempdir().unwrap();
        let mut request = fixture(mode, dir.path());
        request.system_prompt = Some("additional".into());
        let outcome = rewind_codex(request, 1, Some(3)).await;
        let frames = requests(dir.path());
        let config = frames
            .iter()
            .position(|frame| frame["method"] == "config/read")
            .unwrap();
        let fork = frames
            .iter()
            .position(|frame| frame["method"] == "thread/fork");
        if mode == "custom" {
            assert!(matches!(outcome, CodexRewindOutcome::Confirmed(_)));
            assert_eq!(fork, Some(config + 1));
        } else {
            assert_eq!(fork, None);
            assert!(
                matches!(outcome, CodexRewindOutcome::NoEffect { ref reason } if reason.contains("read resolved Codex configuration") && !reason.contains("private config detail"))
            );
        }
    }
}

#[tokio::test]
async fn reads_complete_text_turns_from_legacy_and_paginated_history_without_a_prompt() {
    for mode in ["history-legacy", "history-pages"] {
        let dir = tempfile::tempdir().unwrap();
        let actual = read_codex_history(fixture(mode, dir.path())).await.unwrap();
        let expected = (1..=2)
            .map(|i| CodexHistoryTurn {
                id: format!("turn-{i}"),
                prompt: format!(" Prompt {i}\n"),
                response: format!("Reply {i}\r\n"),
                summaries: Vec::new(),
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
        let requests = requests(dir.path());
        assert_history_only(&requests);
        assert_eq!(
            requests
                .iter()
                .filter(|v| v["method"] == "thread/read" && v["params"]["includeTurns"] == true)
                .count(),
            usize::from(mode == "history-legacy")
        );
        assert_eq!(
            requests
                .iter()
                .filter(|v| v["method"] == "thread/items/list")
                .count(),
            if mode == "history-pages" { 4 } else { 0 }
        );
    }
}

#[tokio::test]
async fn preserves_ordered_public_summaries_and_their_parts_before_the_reply() {
    for mode in ["history-summary-legacy", "history-summary-pages"] {
        let dir = tempfile::tempdir().unwrap();
        let turns = read_codex_history(fixture(mode, dir.path())).await.unwrap();
        assert_eq!(turns.len(), 2);
        assert!(turns[0].summaries.is_empty());
        assert_eq!(
            turns[1].summaries,
            [
                (
                    "summary-2".into(),
                    vec![" First part.\n".into(), "Second part. ".into()]
                ),
                (
                    "summary-2-next".into(),
                    vec!["Later. ".into(), "Done.".into()]
                ),
            ]
        );
        assert_eq!(turns[1].response, "Reply 2\r\n");
        assert_history_only(&requests(dir.path()));
    }
}

#[tokio::test]
async fn refuses_incomplete_ambiguous_or_oversized_history_without_writes() {
    for mode in [
        "history-other-thread",
        "history-incomplete",
        "history-tool",
        "history-raw-reasoning",
        "history-summary-order",
        "history-summary-count",
        "history-summary-items-legacy",
        "history-summary-items-paged",
        "history-summary-size",
        "history-summary-empty",
        "history-summary-wrong-type",
        "history-summary-commentary",
        "history-commentary-only",
        "history-summary-duplicate-id",
        "history-split-summary",
        "history-text-limit",
        "history-cursor",
        "history-missing-item",
        "history-open-item",
        "history-undated-item",
        "history-truncated",
    ] {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            read_codex_history(fixture(mode, dir.path())).await.is_err(),
            "{mode}"
        );
        assert_history_only(&requests(dir.path()));
    }
    let dir = tempfile::tempdir().unwrap();
    let mut request = fixture("history-legacy", dir.path());
    request.session_id = None;
    assert!(read_codex_history(request).await.is_err());
    assert!(!dir.path().join("requests.jsonl").exists());
}

fn assert_history_only(requests: &[Value]) {
    assert!(requests.iter().all(|v| matches!(
        v["method"].as_str(),
        Some(
            "initialize"
                | "initialized"
                | "thread/read"
                | "thread/turns/list"
                | "thread/items/list"
        )
    )));
}
