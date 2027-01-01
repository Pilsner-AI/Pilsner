use pilsner_indexer::{EntryKind, IndexEvent, Indexer, Role, TimelineMessage};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    (dir, root)
}

fn wire(index: &Indexer, ids: &[String], value: Value, kind: &str) -> Value {
    let reply = index.handle_wire(ids, &value).unwrap();
    assert_eq!(reply["type"], "session");
    assert_eq!(reply["message"]["type"], kind);
    reply["message"]["payload"].clone()
}

#[test]
fn content_search_is_ranked_scoped_and_incremental() {
    let (_dir, root) = fixture();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("blocked")).unwrap();
    fs::write(root.join("blocked/fixture.txt"), "blockedword").unwrap();
    fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(root.join("ignored.txt"), "hiddenword").unwrap();
    fs::write(root.join("src/strong.txt"), "piano piano piano\n").unwrap();
    fs::write(
        root.join("src/weak.txt"),
        "piano guitar violin trombone and other instruments",
    )
    .unwrap();
    let index = Indexer::new().unwrap();
    index
        .register_workspace_with_exclusions("ws", &root, &[root.join("blocked")])
        .unwrap();
    let result = index.search("ws", "PIANO", 5).unwrap();
    assert_eq!(
        result.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        ["src/strong.txt", "src/weak.txt"]
    );
    assert!(result[0].score > result[1].score);
    assert!(index.search("ws", "hiddenword", 5).unwrap().is_empty());
    assert!(index.search("ws", "blockedword", 5).unwrap().is_empty());
    let hits = index.quick_open("ws", "stg.txt", 5).unwrap();
    assert_eq!(hits[0].path, "src/strong.txt");
    assert_eq!(hits[0].kind, EntryKind::File);

    fs::write(root.join("src/strong.txt"), "oboe").unwrap();
    index
        .apply_fs_delta("ws", &["src/strong.txt".into()])
        .unwrap();
    assert_eq!(index.search("ws", "piano", 10).unwrap().len(), 1);
    assert_eq!(index.search("ws", "oboe", 10).unwrap()[0].snippet, "oboe");
    assert!(index.apply_fs_delta("ws", &["../outside".into()]).is_err());

    let granted = ["ws".to_owned()];
    let request = json!({"type":"directory_suggestions_request","requestId":"query","query":"strong", "cwd":root,
        "includeFiles":true,"includeDirectories":false});
    let ungranted = wire(
        &index,
        &[],
        request.clone(),
        "directory_suggestions_response",
    );
    assert_eq!(ungranted["entries"], json!([]));
    let suggestions = |query: &str, cwd: Value| {
        let mut msg = request.clone();
        msg["query"] = json!(query);
        msg["cwd"] = cwd;
        wire(&index, &granted, msg, "directory_suggestions_response")["entries"].clone()
    };
    for query in [
        "strong",
        "./src/strong.txt",
        root.join("src/strong.txt").to_str().unwrap(),
    ] {
        assert_eq!(suggestions(query, json!(root))[0]["path"], "src/strong.txt");
    }
    assert!(
        suggestions("../strong", json!(root))
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        suggestions("", json!(root))
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| !entry["path"].as_str().unwrap().contains('/'))
    );
    assert_eq!(suggestions("", Value::Null), json!([]));
    assert_eq!(
        suggestions("strong", Value::Null)[0]["path"],
        json!(root.join("src/strong.txt"))
    );
    let forbidden = wire(
        &index,
        &[],
        json!({"type":"pilsner.index.search.request","workspaceId":"ws","query":"oboe"}),
        "pilsner.index.search.response",
    );
    assert!(forbidden["result"].is_null());
    assert!(index.remove_workspace("ws"));
    assert!(index.search("ws", "oboe", 2).is_err());
}

#[cfg(unix)]
#[test]
fn symlink_targets_outside_the_grant_are_never_indexed() {
    let (dir, root) = fixture();
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let secret = root.join("outside.txt");
    fs::write(&secret, "protectedtoken").unwrap();
    std::os::unix::fs::symlink(&secret, workspace.join("shortcut.txt")).unwrap();
    std::os::unix::fs::symlink(dir.path(), workspace.join("outside")).unwrap();
    let index = Indexer::new().unwrap();
    index.register_workspace("ws", &workspace).unwrap();
    assert_eq!(index.stats("ws").unwrap().paths, 0);
    assert!(index.search("ws", "protectedtoken", 10).unwrap().is_empty());
    index
        .apply_fs_delta("ws", &["outside/outside.txt".into()])
        .unwrap();
    assert!(index.search("ws", "protectedtoken", 10).unwrap().is_empty());
}

fn git(path: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(path)
        .env_remove("GIT_DIR")
        .env_remove("GIT_INDEX_FILE")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .stdout(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn watcher_renames_update_only_the_affected_index_and_git_status() {
    check_watched_rename(false).await;
}

#[tokio::test]
async fn watcher_indexes_a_write_after_the_rename_snapshot() {
    check_watched_rename(true).await;
}

async fn check_watched_rename(write_after_git: bool) {
    let (_dir, root) = fixture();
    let first = root.join("first");
    let second = root.join("second");
    for repo in [&first, &second] {
        fs::create_dir(repo).unwrap();
        git(repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("start.txt"), "initialword").unwrap();
        git(repo, &["add", "--", "."]);
        git(repo, &["commit", "-qm", "fixture"]);
    }
    let index = Indexer::new().unwrap();
    index.register_workspace("one", &first).unwrap();
    index.register_workspace("two", &second).unwrap();
    assert_eq!(
        index.git_snapshot("one").unwrap().branch.as_deref(),
        Some("main")
    );
    let mut events = index.subscribe();

    fs::rename(first.join("start.txt"), first.join("renamed.txt")).unwrap();
    let replace = || fs::write(first.join("renamed.txt"), "replacementword").unwrap();
    if !write_after_git {
        replace();
    }
    // A later write changes the index without changing Git's untracked status.
    // Require both notifications without assuming they arrive in one batch.
    let mut git_seen = false;
    let mut indexed = false;
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        while !git_seen || !indexed {
            match events.recv().await.unwrap() {
                IndexEvent::Git { workspace_id } => {
                    assert_eq!(workspace_id, "one");
                    if write_after_git && !git_seen {
                        replace();
                    }
                    git_seen = true;
                }
                IndexEvent::Files { workspace_id, .. } => {
                    assert_eq!(workspace_id, "one");
                    indexed = index
                        .search("one", "replacementword", 5)
                        .unwrap()
                        .iter()
                        .any(|hit| hit.path == "renamed.txt");
                }
                _ => {}
            }
        }
    })
    .await;
    assert!(
        result.is_ok(),
        "rename timed out: git={git_seen}, indexed={indexed}"
    );
    assert!(index.search("one", "initialword", 5).unwrap().is_empty());
    assert_eq!(
        index.search("two", "initialword", 5).unwrap()[0].path,
        "start.txt"
    );
    assert!(
        index
            .git_snapshot("one")
            .unwrap()
            .changes
            .iter()
            .any(|c| c.path == "renamed.txt")
    );
    assert!(index.git_snapshot("two").unwrap().changes.is_empty());
}

#[test]
fn ranked_conversations_and_timeline_wire_track_replacements_and_epochs() {
    let (_dir, root) = fixture();
    let index = Indexer::new().unwrap();
    index.register_workspace("ws", &root).unwrap();
    index
        .index_conversation("ws", "general", "one", "mandolin music")
        .unwrap();
    index
        .index_conversation("ws", "general", "two", "clarinet music")
        .unwrap();
    index
        .index_conversation("ws", "general", "one", "flute")
        .unwrap();
    assert!(
        index
            .search_conversations("ws", "mandolin", 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        index.search_conversations("ws", "clarinet", 10).unwrap()[0].message_id,
        "two"
    );

    let entry = |sequence, epoch, role, text| TimelineMessage {
        sequence,
        epoch,
        role,
        text,
    };
    index
        .index_timeline_message(
            "ws",
            "agent",
            entry(3, "old-epoch", Role::User, "Old message"),
        )
        .unwrap();
    for seq in 1..=201 {
        index
            .index_timeline_message(
                "ws",
                "agent",
                entry(seq, "epoch", Role::Assistant, "Hello   World hello world"),
            )
            .unwrap();
    }
    assert!(
        index
            .search_conversations("ws", "old", 10)
            .unwrap()
            .is_empty()
    );
    let request = json!({"type":"agent.timeline.search.request","requestId":"tr","agentId":"agent","query":"hello world"});
    let denied = wire(
        &index,
        &[],
        request.clone(),
        "agent.timeline.search.response",
    );
    assert!(denied["error"].is_string());
    let grant = ["ws".into()];
    let first = wire(
        &index,
        &grant,
        request.clone(),
        "agent.timeline.search.response",
    );
    assert_eq!(first["epoch"], "epoch");
    assert_eq!(first["locations"].as_array().unwrap().len(), 200);
    assert_eq!(
        first["locations"][0],
        json!({"seq":1,"role":"assistant","count":2})
    );
    assert_eq!(first["nextCursor"], 200);
    let mut request = request;
    request["cursor"] = first["nextCursor"].clone();
    let second = wire(&index, &grant, request, "agent.timeline.search.response");
    assert_eq!(second["locations"][0]["seq"], 201);
    assert!(second["nextCursor"].is_null());
    index.remove_conversation("ws", "agent").unwrap();
    assert!(
        index
            .search_conversations("ws", "world", 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(index.stats("ws").unwrap().messages, 2);
}

#[tokio::test]
async fn native_watcher_reconciles_a_file_burst_and_rescans_for_ignore_changes() {
    let (_dir, root) = fixture();
    fs::create_dir(root.join("notes")).unwrap();
    fs::write(root.join("notes/old.txt"), "renamedtoken").unwrap();
    fs::write(root.join("notes/deleted.txt"), "deletedtoken").unwrap();
    fs::write(root.join("notes/stable.txt"), "stabletoken").unwrap();
    let index = Indexer::new().unwrap();
    index.register_workspace("ws", &root).unwrap();
    let mut events = index.subscribe();

    fs::rename(root.join("notes/old.txt"), root.join("notes/renamed.txt")).unwrap();
    fs::remove_file(root.join("notes/deleted.txt")).unwrap();
    fs::write(root.join("notes/created.txt"), "createdtoken").unwrap();
    wait_for_files(&mut events, || {
        let renamed = index.search("ws", "renamedtoken", 4).unwrap();
        renamed.len() == 1
            && renamed[0].path == "notes/renamed.txt"
            && index.search("ws", "deletedtoken", 4).unwrap().is_empty()
            && index.search("ws", "createdtoken", 4).unwrap().len() == 1
    })
    .await;

    // No change to the matching file itself: the ignore update needs a full scan.
    fs::write(root.join(".ignore"), "notes/stable.txt\n").unwrap();
    wait_for_files(&mut events, || {
        index.search("ws", "stabletoken", 4).unwrap().is_empty()
    })
    .await;
    fs::remove_file(root.join(".ignore")).unwrap();
    wait_for_files(&mut events, || {
        index.search("ws", "stabletoken", 4).unwrap().len() == 1
    })
    .await;

    assert!(index.remove_workspace("ws"));
    assert!(index.search("ws", "renamedtoken", 4).is_err());
    assert!(!index.remove_workspace("ws"));
}

async fn wait_for_files(
    events: &mut tokio::sync::broadcast::Receiver<IndexEvent>,
    settled: impl Fn() -> bool,
) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(events.recv().await.unwrap(), IndexEvent::Files { workspace_id, .. } if workspace_id == "ws")
                && settled()
            {
                break;
            }
        }
    })
    .await
    .expect("watcher did not publish the expected file state");
}

#[cfg(unix)]
#[test]
fn identical_roots_share_live_files_and_keep_lexical_grants_and_conversations() {
    let (_dir, root) = fixture();
    let checkout = root.join("checkout");
    let alias = root.join("selected-link");
    fs::create_dir(&checkout).unwrap();
    std::os::unix::fs::symlink(&checkout, &alias).unwrap();
    fs::write(checkout.join("notes.txt"), "beforetoken").unwrap();
    let index = Indexer::new().unwrap();
    index.register_workspace("first", &checkout).unwrap();
    index.register_workspace("second", &alias).unwrap();
    index
        .index_conversation("first", "agent", "entry", "workspacesecret")
        .unwrap();
    assert!(
        index
            .search_conversations("second", "workspacesecret", 4)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        index.search("second", "beforetoken", 4).unwrap()[0].path,
        "notes.txt"
    );
    let result = wire(
        &index,
        &["second".into()],
        json!({
            "type":"directory_suggestions_request","requestId":"alias","cwd":alias,
            "query":"notes","includeFiles":true,
        }),
        "directory_suggestions_response",
    );
    assert_eq!(result["entries"][0]["path"], "notes.txt");
    assert!(index.remove_workspace("first"));
    fs::write(checkout.join("notes.txt"), "aftertoken").unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(4);
    loop {
        if !index.search("second", "aftertoken", 4).unwrap().is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "shared watcher stopped prematurely"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}
