use pilsner_workspaces::execute;
use serde_json::{Value, json};
use std::{path::Path, process::Command, time::Duration};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn repo(root: &Path) {
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "Pilsner fixture"]);
    git(root, &["config", "user.email", "fixture@example.invalid"]);
    git(root, &["config", "commit.gpgsign", "false"]);
}

#[tokio::test]
async fn git_status_stage_commit_and_linked_worktree_copy_actual_repo_state() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    repo(root);
    std::fs::write(
        root.join(".worktreeinclude"),
        ".env\n*.local\n!omit.local\nnotes.txt\n",
    )
    .unwrap();
    std::fs::write(root.join(".gitignore"), ".env\n*.local\n/trees/\n").unwrap();
    std::fs::write(root.join("notes.txt"), "tracked\n").unwrap();
    for name in [".env", "take.local", "omit.local"] {
        std::fs::write(root.join(name), name).unwrap();
    }
    execute(
        root,
        "git.stage",
        json!({"paths":[".gitignore",".worktreeinclude","notes.txt"]}),
    )
    .await
    .unwrap();
    let staged = execute(root, "git.diff", json!({"staged":true, "path":"notes.txt"}))
        .await
        .unwrap();
    assert!(staged["diff"].as_str().unwrap().contains("+tracked"));
    let commit = execute(
        root,
        "git.commit",
        json!({"message":"first fixture commit"}),
    )
    .await
    .unwrap();
    assert!(commit["commit"].as_str().unwrap().len() >= 40);
    assert!(
        execute(
            root,
            "worktree.create",
            json!({"path":"trees/demo","branch":"demo","copy_include":true})
        )
        .await
        .is_err()
    );
    let worktree = execute(
        root,
        "worktree.create",
        json!({
            "path":"trees/demo","branch":"demo","copy_include":true,"trusted":true
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        worktree["includes"]["copied"],
        json!([".env", "take.local"])
    );
    assert_eq!(
        std::fs::read_to_string(root.join("trees/demo/.env")).unwrap(),
        ".env"
    );
    assert!(!root.join("trees/demo/omit.local").exists());
    let listing = execute(root, "worktree.list", Value::Null).await.unwrap();
    assert!(
        listing["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["branch"] == "refs/heads/demo")
    );
    let repeat = execute(
        root,
        "worktree.copy_include",
        json!({"path":"trees/demo","trusted":true}),
    )
    .await
    .unwrap();
    assert_eq!(repeat["copied"], json!([]));
    assert!(
        repeat["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == ".env")
    );
    let status = execute(root, "git.status", Value::Null).await.unwrap();
    assert_eq!(status["branch"], "main");
    assert!(status["entries"].as_array().unwrap().is_empty());
    execute(
        root,
        "worktree.remove",
        json!({"path":"trees/demo","force":true}),
    )
    .await
    .unwrap();
    assert!(!root.join("trees/demo").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn file_apis_deny_escape_and_cross_symlink_writes() {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = home.path();
    std::fs::write(outside.path().join("secret"), "outside").unwrap();
    symlink(outside.path(), root.join("link")).unwrap();
    for path in ["../outside", "/etc/passwd", "link/secret", ".git/config"] {
        assert!(
            execute(root, "file.read", json!({"path":path}))
                .await
                .is_err(),
            "{path}"
        );
        assert!(
            execute(
                root,
                "file.write",
                json!({"path":path,"text":"overwrite","replace":true})
            )
            .await
            .is_err(),
            "{path}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(outside.path().join("secret")).unwrap(),
        "outside"
    );
    execute(root, "file.mkdir", json!({"path":"safe","parents":true}))
        .await
        .unwrap();
    execute(
        root,
        "file.write",
        json!({"path":"safe/file","base64":"AAH/"}),
    )
    .await
    .unwrap();
    let bytes = execute(root, "file.read", json!({"path":"safe/file"}))
        .await
        .unwrap();
    assert_eq!(bytes["base64"], "AAH/");
    assert!(bytes["text"].is_null());
    execute(
        root,
        "file.rename",
        json!({"from":"safe/file","to":"safe/name"}),
    )
    .await
    .unwrap();
    assert!(root.join("safe/name").is_file());
    execute(root, "file.remove", json!({"path":"safe/name"}))
        .await
        .unwrap();
    assert!(!root.join("safe/name").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn scripts_enforce_trust_and_service_stop_preserves_captured_output() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let script = json!({"program":"/bin/sh","args":["-c","printf hello"]});
    assert!(execute(root, "script.run", script.clone()).await.is_err());
    let mut trusted = script;
    trusted["trusted"] = json!(true);
    assert_eq!(
        execute(root, "script.run", trusted).await.unwrap()["stdout"],
        "hello"
    );
    let service = execute(
        root,
        "service.start",
        json!({
            "name":"worker", "trusted":true, "allocate_port":true, "program":"/bin/sh",
            "args":["-c","printf 'READY:%s' \"$PORT\"; sleep 30"]
        }),
    )
    .await
    .unwrap();
    let expected = format!("READY:{}", service["port"].as_u64().unwrap());
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let view = execute(root, "service.list", Value::Null).await.unwrap();
            if view["services"][0]["stdout"] == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        execute(root, "service.stop", json!({"name":"worker"}))
            .await
            .unwrap()["stopping"],
        true
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let view = execute(root, "service.list", Value::Null).await.unwrap();
            if !view["services"][0]["exit_code"].is_null() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}
