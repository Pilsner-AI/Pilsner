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
    assert_eq!(files[0]["hunks"][0]["lines"][1]["content"], "working");
    assert_eq!(files[1]["path"], "new.txt");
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
    assert!(!binary[1].windows(7).any(|window| window == b"working"));
    git(&root, &["add", "--", "tracked.txt"]);
    let pushed = bridge
        .refresh(&mut session, std::slice::from_ref(&root), &blocked)
        .await;
    let binary = capture_binary(&pushed);
    assert_eq!(&binary[0][..5], &[0x40, 0, 1, 2, 0]);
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
