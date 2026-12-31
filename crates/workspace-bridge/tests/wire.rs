use pilsner_workspace_bridge::{Bridge, Frame, Session};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;

fn fixture() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir(&root).unwrap();
    (dir, root.canonicalize().unwrap())
}

fn payload(frame: &Frame, kind: &str) -> Value {
    let Frame::Json(frame) = frame else {
        panic!("expected session response");
    };
    assert_eq!(frame["type"], "session");
    assert_eq!(frame["message"]["type"], kind);
    let payload = frame["message"]["payload"].clone();
    if let Some(path) = std::env::var_os("PILSNER_TEST_WIRE_CAPTURE") {
        use std::io::Write;
        writeln!(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap(),
            "{frame}"
        )
        .unwrap();
    }
    payload
}

async fn handle(
    bridge: &Bridge,
    session: &mut Session,
    root: &Path,
    blocked: &[PathBuf],
    mut request: Value,
) -> Vec<Frame> {
    if request.get("cwd").is_none() {
        request["cwd"] = json!(root);
    }
    request["requestId"] = json!("fixture-req");
    bridge
        .handle(
            session,
            std::slice::from_ref(&root.to_path_buf()),
            blocked,
            &request,
            true,
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn new_watched_file_settles_before_reporting_its_first_revision() {
    let (_dir, root) = fixture();
    let bridge = Bridge::default();
    let mut session = Session::default();
    let reply = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"fs.file.subscribe.request","path":"later.txt"}),
    )
    .await;
    assert_eq!(
        payload(&reply[0], "fs.file.subscribe.response")["initial"]["status"],
        "missing"
    );
    let path = root.join("later.txt");
    let roots = std::slice::from_ref(&root);
    fs::write(&path, []).unwrap();
    let (updates, ()) = tokio::join!(bridge.refresh(&mut session, roots, &[]), async {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        fs::write(&path, "peer-only").unwrap();
    });
    assert_eq!(updates.len(), 1);
    assert_eq!(payload(&updates[0], "fs.file.update")["version"]["size"], 9);
    fs::write(&path, []).unwrap();
    let empty = bridge.refresh(&mut session, roots, &[]).await;
    assert_eq!(payload(&empty[0], "fs.file.update")["version"]["size"], 0);
    assert!(bridge.refresh(&mut session, roots, &[]).await.is_empty());
}

#[tokio::test]
async fn explorer_watches_and_concurrent_writes_use_the_current_revision() {
    let (_dir, root) = fixture();
    fs::write(root.join("notes.txt"), "first\n").unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    fs::create_dir(root.join("private")).unwrap();
    fs::write(root.join("private/memo"), "excluded").unwrap();
    let blocked = [root.join("private")];
    let bridge = Bridge::default();
    let mut first = Session::default();
    let mut second = Session::default();
    let reply = handle(
        &bridge,
        &mut first,
        &root,
        &blocked,
        json!({"type":"file_explorer_request","mode":"list"}),
    )
    .await;
    let listed = payload(&reply[0], "file_explorer_response");
    assert_eq!(listed["requestId"], "fixture-req");
    assert_eq!(listed["directory"]["entries"].as_array().unwrap().len(), 2);
    assert_eq!(listed["directory"]["entries"][0]["kind"], "directory");
    let reply = handle(
        &bridge,
        &mut first,
        &root,
        &blocked,
        json!({"type":"fs.file.subscribe.request","path":"notes.txt","subscriptionId":"s1"}),
    )
    .await;
    let version = payload(&reply[0], "fs.file.subscribe.response")["initial"].clone();
    assert_eq!(version["status"], "ready");
    let request = |content: &str| {
        json!({"type":"fs.file.write.request","path":"notes.txt","content":content,
        "expectedModifiedAt":version["modifiedAt"],"expectedRevision":version["revision"]})
    };
    let (a, b) = tokio::join!(
        handle(&bridge, &mut first, &root, &blocked, request("second\n")),
        handle(&bridge, &mut second, &root, &blocked, request("third\n"))
    );
    let one = payload(&a[0], "fs.file.write.response");
    let two = payload(&b[0], "fs.file.write.response");
    let mut statuses = [
        one["result"]["status"].as_str().unwrap(),
        two["result"]["status"].as_str().unwrap(),
    ];
    statuses.sort();
    assert_eq!(statuses, ["conflict", "written"]);
    let changes = bridge
        .refresh(&mut first, std::slice::from_ref(&root), &blocked)
        .await;
    let changed = payload(&changes[0], "fs.file.update");
    let updated = changed["version"]["revision"].as_str().unwrap();
    assert_ne!(updated, version["revision"]);
    let reply = handle(
        &bridge,
        &mut first,
        &root,
        &blocked,
        json!({"type":"file_explorer_request","mode":"file",
        "path":"notes.txt","ifRevision":updated,"acceptBinary":true}),
    )
    .await;
    assert_eq!(
        payload(&reply[0], "file_explorer_response")["notModified"],
        true
    );

    let wire = handle(
        &bridge,
        &mut first,
        &root,
        &blocked,
        json!({"type":"file_explorer_request","mode":"file",
        "path":"notes.txt","acceptBinary":true}),
    )
    .await;
    let bytes = capture_binary(&wire);
    assert_eq!(
        bytes.iter().map(|f| f[0]).collect::<Vec<_>>(),
        [0x10, 0x11, 0x12]
    );
    let start = 2 + bytes[0][1] as usize;
    assert_eq!(&bytes[0][2..start], b"fixture-req");
    let metadata: Value = serde_json::from_slice(&bytes[0][start + 2..]).unwrap();
    assert_eq!(metadata["revision"], updated);
    assert_eq!(
        &bytes[1][start..],
        fs::read(root.join("notes.txt")).unwrap()
    );

    let remove = handle(
        &bridge,
        &mut first,
        &root,
        &blocked,
        json!({"type":"fs.entry.delete.request","path":"notes.txt"}),
    )
    .await;
    assert_eq!(
        payload(&remove[0], "fs.entry.delete.response")["success"],
        true
    );
    let changes = bridge
        .refresh(&mut first, std::slice::from_ref(&root), &blocked)
        .await;
    assert_eq!(
        payload(&changes[0], "fs.file.update")["version"]["status"],
        "missing"
    );
    first.release("s1");
    assert!(
        bridge
            .refresh(&mut first, std::slice::from_ref(&root), &blocked)
            .await
            .is_empty()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn nested_git_diff_only_reads_its_granted_subtree() {
    use std::os::unix::fs::symlink;
    let (_dir, repository) = fixture();
    let child = repository.join("project");
    let adjacent = child.join("adjacent");
    fs::create_dir_all(&adjacent).unwrap();
    fs::create_dir(repository.join("sibling")).unwrap();
    fs::write(child.join("inside.txt"), "before\n").unwrap();
    fs::write(child.join("move-out.txt"), "inside before rename\n").unwrap();
    fs::write(
        repository.join("sibling/move-in-private.txt"),
        "incoming bytes\n",
    )
    .unwrap();
    fs::write(adjacent.join("other-private.txt"), "adjacent original\n").unwrap();
    fs::write(repository.join("parent-private.txt"), "private original\n").unwrap();
    symlink("../parent-private.txt", child.join("old-link")).unwrap();
    git(&repository, &["init", "-q"]);
    git(&repository, &["add", "-A"]);
    git(
        &repository,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "initial",
        ],
    );
    fs::write(
        repository.join("parent-private.txt"),
        "parent changed secret\n",
    )
    .unwrap();
    fs::write(
        adjacent.join("other-private.txt"),
        "adjacent changed secret\n",
    )
    .unwrap();
    let blocked = [adjacent];
    let scoped_status =
        || pilsner_workspace_bridge::history::nested_checkout_status(&child, &blocked);
    assert_eq!(scoped_status().await.unwrap()["isDirty"], false);
    fs::write(child.join("inside.txt"), "inside changed\n").unwrap();
    fs::write(child.join("inside-new.txt"), "inside untracked\n").unwrap();
    fs::remove_file(child.join("old-link")).unwrap();
    symlink("../sibling", child.join("link-to-sibling")).unwrap();
    git(
        &repository,
        &["mv", "project/move-out.txt", "sibling/private-new-name.txt"],
    );
    git(
        &repository,
        &["mv", "sibling/move-in-private.txt", "project/moved-in.txt"],
    );
    let bridge = Bridge::default();
    let mut session = Session::default();
    let compare = json!({"type":"checkout.diff.get.request","compare":{"mode":"uncommitted"}});
    let frames = handle(&bridge, &mut session, &child, &blocked, compare).await;
    let response = payload(&frames[0], "checkout.diff.get.response");
    assert!(response["error"].is_null(), "{response}");
    let names = response["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        names,
        [
            "inside-new.txt",
            "inside.txt",
            "move-out.txt",
            "moved-in.txt"
        ]
        .into_iter()
        .collect()
    );
    assert!(!response.to_string().contains("private"), "{response}");
    assert!(
        response["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["oldPath"].is_null())
    );
    assert_eq!(scoped_status().await.unwrap()["isDirty"], true);
    let denied = handle(
        &bridge,
        &mut session,
        &child,
        &blocked,
        json!({
            "type":"checkout.diff.get.request","cwd":repository,"compare":{"mode":"uncommitted"}
        }),
    )
    .await;
    assert!(payload(&denied[0], "checkout.diff.get.response")["error"].is_object());
    let denied = handle(
        &bridge,
        &mut session,
        &child,
        &blocked,
        json!({
            "type":"diff.subscribe.request","base":{"kind":"rev","rev":"HEAD^"},
            "head":{"kind":"worktree"}
        }),
    )
    .await;
    assert!(payload(&denied[0], "diff.subscribe.response")["error"].is_object());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn folder_move_requires_confirmation_and_keeps_protected_descendants() {
    use std::os::unix::fs::symlink;
    let (dir, root) = fixture();
    let home = dir.path().join("home");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(root.join("target/nested")).unwrap();
    fs::write(root.join("target/nested/file"), b"preserve these bytes").unwrap();
    fs::write(root.join("ordinary"), b"unchanged").unwrap();
    let bridge = Bridge::with_trash_home(home.clone());
    let mut session = Session::default();
    let request = json!({"type":"fs.entry.delete.request","path":"target"});
    for denied in [
        request.clone(),
        json!({"type":"fs.entry.delete.request","path":"target","confirmedDirectory":false}),
    ] {
        let reply = handle(&bridge, &mut session, &root, &[], denied).await;
        let body = payload(&reply[0], "fs.entry.delete.response");
        assert_eq!(body["success"], false);
        assert_eq!(
            body["error"],
            "Folder deletion requires explicit confirmation"
        );
    }
    let empty = root.join("empty");
    fs::create_dir(&empty).unwrap();
    let reply = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"fs.entry.delete.request","path":"empty"}),
    )
    .await;
    assert_eq!(
        payload(&reply[0], "fs.entry.delete.response")["success"],
        false
    );
    assert!(empty.is_dir());
    let confirmed =
        json!({"type":"fs.entry.delete.request","path":"target","confirmedDirectory":true});
    let nested_workspace = [root.join("target/nested")];
    let reply = handle(
        &bridge,
        &mut session,
        &root,
        &nested_workspace,
        confirmed.clone(),
    )
    .await;
    assert_eq!(
        payload(&reply[0], "fs.entry.delete.response")["success"],
        false
    );
    let link = root.join("target/nested/link");
    symlink(root.join("ordinary"), &link).unwrap();
    let reply = handle(&bridge, &mut session, &root, &[], confirmed.clone()).await;
    assert_eq!(
        payload(&reply[0], "fs.entry.delete.response")["success"],
        false
    );
    fs::remove_file(link).unwrap();
    let reply = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"fs.entry.delete.request","path":"ordinary","confirmedDirectory":true}),
    )
    .await;
    assert_eq!(
        payload(&reply[0], "fs.entry.delete.response")["success"],
        false
    );
    assert!(!home.join("workspace-trash").exists());
    let reply = handle(&bridge, &mut session, &root, &[], confirmed).await;
    assert_eq!(
        payload(&reply[0], "fs.entry.delete.response")["success"],
        true
    );
    assert!(!root.join("target").exists());
    let receipt = fs::read_dir(home.join("workspace-trash"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::read(receipt.join("tree/nested/file")).unwrap(),
        b"preserve these bytes"
    );
    assert_eq!(fs::read(root.join("ordinary")).unwrap(), b"unchanged");
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_forged_cwd_traversal_and_symlink_targets() {
    let (dir, root) = fixture();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "private").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("shortcut")).unwrap();
    let bridge = Bridge::default();
    let mut session = Session::default();
    for (cwd, path) in [
        (&outside, "secret.txt"),
        (&root, "../outside/secret.txt"),
        (&root, "shortcut/secret.txt"),
    ] {
        let result = handle(
            &bridge,
            &mut session,
            &root,
            &[],
            json!({"type":"file_explorer_request","mode":"file",
            "cwd":cwd,"path":path}),
        )
        .await;
        let refused = payload(&result[0], "file_explorer_response");
        assert!(refused["error"].is_string());
        assert!(refused["file"].is_null());
    }
    let forged=handle(&bridge,&mut session,&root,&[],json!({"type":"fs.file.write.request",
        "path":"shortcut/secret.txt","content":"overwrite","expectedModifiedAt":"2026-12-14T12:00:00.000Z"})).await;
    assert_eq!(
        payload(&forged[0], "fs.file.write.response")["result"]["status"],
        "error"
    );
    assert_eq!(fs::read(outside.join("secret.txt")).unwrap(), b"private");
}

fn git(root: &Path, args: &[&str]) {
    let result = Command::new("git")
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .stdout(Stdio::null())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[tokio::test]
async fn legacy_and_binary_diff_report_real_git_changes_without_leaking_blocked_files() {
    let (_dir, root) = fixture();
    git(&root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("tracked.txt"), "old\n").unwrap();
    fs::create_dir(root.join("private")).unwrap();
    fs::write(root.join("private/memo"), "secret").unwrap();
    git(&root, &["add", "--", "."]);
    git(&root, &["commit", "-qm", "initial"]);
    fs::write(root.join("tracked.txt"), "staged\n").unwrap();
    git(&root, &["add", "--", "tracked.txt"]);
    fs::write(root.join("tracked.txt"), "working\n").unwrap();
    fs::write(root.join("new.txt"), "new\n").unwrap();
    fs::write(root.join("private/memo"), "not for clients").unwrap();
    let blocked = [root.join("private")];
    let bridge = Bridge::default();
    let mut session = Session::default();
    let out = handle(
        &bridge,
        &mut session,
        &root,
        &blocked,
        json!({"type":"checkout.diff.get.request","compare":{"mode":"uncommitted"}}),
    )
    .await;
    let legacy = payload(&out[0], "checkout.diff.get.response");
    assert!(legacy["error"].is_null(), "{legacy}");
    let files = legacy["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{legacy}");
    assert_eq!(files[0]["path"], "tracked.txt");
    assert_eq!(
        files[0]["hunks"][0]["lines"],
        json!([
            {"type":"header","content":"@@ -1 +1 @@"},
            {"type":"remove","content":"old"},
            {"type":"add","content":"working"}
        ])
    );
    assert_eq!(files[1]["path"], "new.txt");
    assert_eq!(
        files[1]["hunks"][0]["lines"],
        json!([
            {"type":"header","content":"@@ -0,0 +1 @@"},
            {"type":"add","content":"new"}
        ])
    );
    assert!(!legacy.to_string().contains("not for clients"));

    let out = handle(
        &bridge,
        &mut session,
        &root,
        &blocked,
        json!({"type":"diff.subscribe.request",
        "base":{"kind":"rev","rev":"HEAD"},"head":{"kind":"index"}}),
    )
    .await;
    let subscription = payload(&out[0], "diff.subscribe.response");
    assert!(subscription["error"].is_null(), "{subscription}");
    let binary = capture_binary(&out[1..]);
    assert_eq!(
        binary.iter().map(|f| f[0]).collect::<Vec<_>>(),
        [0x40, 0x41, 0x42]
    );
    assert!(binary[1].windows(6).any(|window| window == b"staged"));
    assert!(binary[1].windows(11).any(|window| window == b"@@ -1 +1 @@"));
    assert!(!binary[1].windows(7).any(|window| window == b"working"));
    git(&root, &["add", "--", "tracked.txt"]);
    let pushed = bridge
        .refresh(&mut session, std::slice::from_ref(&root), &blocked)
        .await;
    let binary = capture_binary(&pushed);
    assert_eq!(&binary[0][..5], &[0x40, 0, 1, 2, 1]);
    assert!(binary[1].windows(7).any(|window| window == b"working"));

    let wrong = handle(
        &bridge,
        &mut session,
        &root,
        &blocked,
        json!({"type":"diff.subscribe.request",
        "base":{"kind":"worktree"},"head":{"kind":"index"}}),
    )
    .await;
    assert_eq!(
        payload(&wrong[0], "diff.subscribe.response")["error"]["code"],
        "INVALID_COMPARE"
    );
}

#[tokio::test]
async fn workspace_diff_preserves_blank_context_despite_local_git_config() {
    let (_dir, root) = fixture();
    git(&root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("notes.txt"), "before\n\nold\nafter\n").unwrap();
    git(&root, &["add", "--", "notes.txt"]);
    git(&root, &["commit", "-qm", "initial"]);
    git(&root, &["config", "diff.suppressBlankEmpty", "true"]);
    fs::write(root.join("notes.txt"), "before\n\nnew\nafter\n").unwrap();

    let frames = handle(
        &Bridge::default(),
        &mut Session::default(),
        &root,
        &[],
        json!({"type":"checkout.diff.get.request","compare":{"mode":"uncommitted"}}),
    )
    .await;
    let reply = payload(&frames[0], "checkout.diff.get.response");
    assert!(reply["error"].is_null(), "{reply}");
    assert_eq!(
        reply["files"][0]["hunks"][0]["lines"],
        json!([
            {"type":"header","content":"@@ -1,4 +1,4 @@"},
            {"type":"context","content":"before"},
            {"type":"context","content":""},
            {"type":"remove","content":"old"},
            {"type":"add","content":"new"},
            {"type":"context","content":"after"}
        ])
    );
}

#[tokio::test]
async fn app_commit_all_and_staged_only_update_real_git_history_and_diff() {
    let (_dir, root) = fixture();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Fixture"]);
    git(&root, &["config", "user.email", "fixture@example.invalid"]);
    fs::write(root.join("tracked.txt"), "initial\n").unwrap();
    git(&root, &["add", "--", "tracked.txt"]);
    git(&root, &["commit", "-qm", "initial"]);
    fs::write(root.join("tracked.txt"), "staged\n").unwrap();
    git(&root, &["add", "--", "tracked.txt"]);
    fs::write(root.join("tracked.txt"), "working\n").unwrap();
    fs::write(root.join("new.txt"), "untracked\n").unwrap();
    let bridge = Bridge::default();
    let mut session = Session::default();
    let subscription = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"subscribe_checkout_diff_request","compare":{"mode":"uncommitted"}}),
    )
    .await;
    let before = payload(&subscription[0], "subscribe_checkout_diff_response");
    assert_eq!(before["files"].as_array().unwrap().len(), 2);

    let request = |add_all| json!({"type":"checkout_commit_request","addAll":add_all});
    let blocked = [root.join("new.txt")];
    let denied = handle(&bridge, &mut session, &root, &blocked, request(true)).await;
    assert_eq!(
        payload(&denied[0], "checkout_commit_response")["error"]["code"],
        "NOT_ALLOWED"
    );
    let denied = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"checkout_commit_request","cwd":root.parent()}),
    )
    .await;
    assert_eq!(
        payload(&denied[0], "checkout_commit_response")["error"]["code"],
        "NOT_ALLOWED"
    );

    let staged = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"checkout_commit_request","addAll":false,"message":"Keep this staged edit"}),
    )
    .await;
    assert_eq!(
        payload(&staged[0], "checkout_commit_response"),
        json!({"cwd":root,"requestId":"fixture-req","success":true,"error":null})
    );
    let git_read = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(
        git_read(&["log", "-1", "--format=%s"]),
        "Keep this staged edit\n"
    );
    assert_eq!(git_read(&["show", "HEAD:tracked.txt"]), "staged\n");
    assert_eq!(
        git_read(&["status", "--short"]),
        " M tracked.txt\n?? new.txt\n"
    );

    let all = handle(&bridge, &mut session, &root, &[], request(true)).await;
    assert_eq!(
        payload(&all[0], "checkout_commit_response")["success"],
        true
    );
    assert_eq!(
        git_read(&["log", "-1", "--format=%s"]),
        "Update new.txt and 1 more\n"
    );
    assert_eq!(git_read(&["show", "HEAD:tracked.txt"]), "working\n");
    assert_eq!(git_read(&["show", "HEAD:new.txt"]), "untracked\n");
    assert_eq!(git_read(&["status", "--short"]), "");
    let updates = bridge
        .refresh(&mut session, std::slice::from_ref(&root), &[])
        .await;
    let after = payload(&updates[0], "checkout_diff_update");
    assert_eq!(after["subscriptionId"], before["subscriptionId"]);
    assert_eq!(after["files"], json!([]));

    let clean = handle(&bridge, &mut session, &root, &[], request(false)).await;
    assert_eq!(
        payload(&clean[0], "checkout_commit_response")["success"],
        false
    );
    assert_eq!(git_read(&["rev-list", "--count", "HEAD"]), "3\n");
}

#[tokio::test]
async fn branch_picker_search_and_switch_keep_dirty_and_ignored_files() {
    let (dir, root) = fixture();
    git(&root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("tracked"), "base\n").unwrap();
    fs::write(root.join(".gitignore"), "ignore-me\n").unwrap();
    git(&root, &["add", "--", "."]);
    git(&root, &["commit", "-qm", "base"]);
    git(&root, &["branch", "occupied"]);
    let linked = dir.path().join("linked");
    git(
        &root,
        &["worktree", "add", linked.to_str().unwrap(), "occupied"],
    );
    git(&root, &["switch", "-c", "feature/target"]);
    fs::write(root.join("tracked"), "target\n").unwrap();
    fs::write(root.join("ignore-me"), "tracked on target\n").unwrap();
    git(&root, &["add", "-f", "--", "tracked", "ignore-me"]);
    git(&root, &["commit", "-qm", "target"]);
    git(&root, &["update-ref", "refs/remotes/origin/cached", "HEAD"]);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://disconnected.invalid/test.git",
        ],
    );
    git(&root, &["switch", "main"]);
    let bridge = Bridge::default();
    let mut session = Session::default();
    git(
        &root,
        &["update-ref", "refs/remotes/origin/main", "feature/target"],
    );
    let divergence = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"branch_suggestions_request","query":"main","limit":1}),
    )
    .await;
    let detail = &payload(&divergence[0], "branch_suggestions_response")["branchDetails"][0];
    assert_eq!(detail["localAhead"], 0);
    assert_eq!(detail["localBehind"], 1);
    let lookup = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"branch_suggestions_request","query":"FEAT","limit":1}),
    )
    .await;
    assert_eq!(
        payload(&lookup[0], "branch_suggestions_response")["branches"],
        json!(["feature/target"])
    );
    let lookup = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"branch_suggestions_request","query":"cached","refMode":"exact"}),
    )
    .await;
    assert_eq!(
        payload(&lookup[0], "branch_suggestions_response")["branches"],
        json!(["refs/remotes/origin/cached"])
    );
    let lookup = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"validate_branch_request","branchName":"cached"}),
    )
    .await;
    assert_eq!(
        payload(&lookup[0], "validate_branch_response"),
        json!({"requestId":"fixture-req","exists":true,"resolvedRef":"origin/cached","isRemote":true,"error":null})
    );
    let lookup = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"validate_branch_request","branchName":"@{-1}"}),
    )
    .await;
    assert!(payload(&lookup[0], "validate_branch_response")["error"].is_string());

    let tree_request =
        json!({"type":"checkout.worktrees.list.request", "cwd":root, "requestId":"trees"});
    let limited = bridge
        .handle(
            &mut session,
            std::slice::from_ref(&root),
            &[],
            &tree_request,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        payload(&limited[0], "checkout.worktrees.list.response")["worktrees"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let full = bridge
        .handle(
            &mut session,
            &[root.clone(), linked],
            &[],
            &tree_request,
            false,
        )
        .await
        .unwrap();
    let worktrees = payload(&full[0], "checkout.worktrees.list.response");
    assert_eq!(worktrees["worktrees"][0]["containsCwd"], true);
    assert_eq!(worktrees["worktrees"][1]["branchName"], "occupied");

    let switch = |branch| json!({"type":"checkout_switch_branch_request","branch":branch});
    let denied = handle(&bridge, &mut session, &root, &[], switch("occupied")).await;
    assert!(
        payload(&denied[0], "checkout_switch_branch_response")["error"]["message"]
            .as_str()
            .unwrap()
            .contains("another worktree")
    );
    for (file, content) in [("tracked", "keep dirty\n"), ("ignore-me", "keep ignored\n")] {
        fs::write(root.join(file), content).unwrap();
        let dirty = handle(&bridge, &mut session, &root, &[], switch("feature/target")).await;
        assert_eq!(
            payload(&dirty[0], "checkout_switch_branch_response")["success"],
            false
        );
        assert_eq!(fs::read_to_string(root.join(file)).unwrap(), content);
        if file == "tracked" {
            fs::write(root.join(file), "base\n").unwrap();
        } else {
            fs::remove_file(root.join(file)).unwrap();
        }
    }
    let switched = handle(&bridge, &mut session, &root, &[], switch("cached")).await;
    let switched = payload(&switched[0], "checkout_switch_branch_response");
    assert_eq!(switched["source"], "remote", "{switched}");
    assert_eq!(
        fs::read_to_string(root.join("tracked")).unwrap(),
        "target\n"
    );
    let switched = handle(&bridge, &mut session, &root, &[], switch("refs/heads/main")).await;
    assert_eq!(
        payload(&switched[0], "checkout_switch_branch_response")["source"],
        "local"
    );
    assert_eq!(fs::read_to_string(root.join("tracked")).unwrap(), "base\n");
}

fn capture_binary(frames: &[Frame]) -> Vec<Vec<u8>> {
    use std::io::Write;
    let file = std::env::var_os("PILSNER_TEST_WIRE_BINARY").map(|path| {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap()
    });
    let mut capture = file;
    frames
        .iter()
        .map(|frame| match frame {
            Frame::Binary(bytes) => {
                if let Some(output) = capture.as_mut() {
                    let hex = bytes
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>();
                    writeln!(output, "{hex}").unwrap();
                }
                bytes.clone()
            }
            Frame::Json(_) => panic!("expected binary frame"),
        })
        .collect()
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn large_text_files_are_observed_but_cannot_be_replaced_by_editor_writes() {
    use std::io::{Seek, SeekFrom, Write};

    let (_dir, root) = fixture();
    let path = root.join("large.txt");
    const SIZE: usize = 9 * 1024 * 1024;
    fs::write(&path, vec![b'a'; SIZE]).unwrap();
    let bridge = Bridge::default();
    let mut session = Session::default();
    let reply = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"fs.file.subscribe.request","path":"large.txt","subscriptionId":"large"}),
    )
    .await;
    let initial = &payload(&reply[0], "fs.file.subscribe.response")["initial"];
    assert_eq!(initial["status"], "ready");
    assert_eq!(initial["kind"], "text");
    assert_eq!(initial["size"], SIZE);
    assert!(
        bridge
            .refresh(&mut session, std::slice::from_ref(&root), &[])
            .await
            .is_empty()
    );

    let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(SeekFrom::End(-1)).unwrap();
    file.write_all(b"b").unwrap();
    let updates = bridge
        .refresh(&mut session, std::slice::from_ref(&root), &[])
        .await;
    let version = &payload(&updates[0], "fs.file.update")["version"];
    assert_eq!(version["size"], SIZE);
    assert_ne!(version["revision"], initial["revision"]);

    let reply = handle(
        &bridge,
        &mut session,
        &root,
        &[],
        json!({"type":"fs.file.write.request","path":"large.txt","content":"replacement",
               "expectedModifiedAt":version["modifiedAt"],"expectedRevision":version["revision"]}),
    )
    .await;
    assert_eq!(
        payload(&reply[0], "fs.file.write.response")["result"]["status"],
        "error"
    );
    assert_eq!(fs::metadata(path).unwrap().len(), SIZE as u64);
}
