use pilsner_workspaces::creation::{
    SetupState, WorktreeSource, prepare_worktree, reserve_blocked_setup, reserve_reviewed_setup,
    worktree_setup,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const FIRST: &str = "wks_1111111111111111";
const SECOND: &str = "wks_2222222222222222";
const THIRD: &str = "wks_3333333333333333";

fn git_output(path: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap()
}

fn git(path: &Path, args: &[&str]) -> String {
    let out = git_output(path, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn fixture(config: Option<Value>) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.join("repo");
    let trees = root.join("trees");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&trees).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("tracked.txt"), "original\n").unwrap();
    if let Some(config) = config {
        fs::write(repo.join("paseo.json"), config.to_string()).unwrap();
    }
    git(&repo, &["add", "--", "."]);
    git(&repo, &["commit", "-m", "base"]);
    (dir, repo, trees)
}

fn source(value: Value) -> WorktreeSource {
    let mut value = value;
    value["kind"] = json!("worktree");
    serde_json::from_value(value).unwrap()
}

#[tokio::test]
async fn real_branch_off_and_checkout_resolve_collisions_and_retry_exactly() {
    let (_dir, repo, trees) = fixture(None);
    git(&repo, &["branch", "feature/existing"]);
    fs::create_dir(trees.join("feature-path")).unwrap();
    fs::write(trees.join("feature-path/keep"), "do not erase").unwrap();
    fs::write(repo.join("tracked.txt"), "uncommitted main edit\n").unwrap();
    let branch_off = source(
        json!({"action":"branch-off","refName":"main","branchName":"Feature/Fix_123","worktreeSlug":"feature-path"}),
    );
    let first = prepare_worktree(&repo, &trees, FIRST, &branch_off, false)
        .await
        .unwrap();
    assert_eq!(first.path, trees.join("feature-path-1"));
    assert_eq!(first.branch, "Feature/Fix_123");
    assert_eq!(first.base_ref, "main");
    assert_eq!(first.setup, SetupState::Completed);
    assert_eq!(
        git(&first.path, &["branch", "--show-current"]),
        "Feature/Fix_123"
    );
    assert_eq!(git(&first.path, &["status", "--porcelain"]), "");
    assert_eq!(
        fs::read_to_string(first.path.join("tracked.txt")).unwrap(),
        "original\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("tracked.txt")).unwrap(),
        "uncommitted main edit\n"
    );
    assert_eq!(
        fs::read_to_string(trees.join("feature-path/keep")).unwrap(),
        "do not erase"
    );
    let retry = prepare_worktree(&repo, &trees, FIRST, &branch_off, false)
        .await
        .unwrap();
    assert_eq!(retry, first);

    let checkout =
        source(json!({"action":"checkout","refName":"feature/existing","worktreeSlug":"existing"}));
    assert!(
        prepare_worktree(&repo, &trees, FIRST, &checkout, false)
            .await
            .is_err()
    );
    let second = prepare_worktree(&repo, &trees, SECOND, &checkout, false)
        .await
        .unwrap();
    assert_eq!(
        git(&second.path, &["branch", "--show-current"]),
        "feature/existing"
    );
    let third = prepare_worktree(&repo, &trees, THIRD, &checkout, false)
        .await
        .unwrap();
    assert_eq!(third.path, trees.join("existing-1"));
    assert_eq!(
        git(&third.path, &["branch", "--show-current"]),
        "feature/existing-1"
    );
}

#[tokio::test]
async fn invalid_and_outside_sources_create_no_checkout() {
    let (_dir, repo, trees) = fixture(None);
    let (_outside_dir, outside, _other_trees) = fixture(None);
    for request in [
        json!({"worktreeSlug":"../outside"}),
        json!({"branchName":"-f"}),
        json!({"refName":"refs/heads/missing"}),
        json!({"action":"checkout"}),
        json!({"cwd":outside,"action":"branch-off"}),
        json!({"checkoutSource":{"kind":"change_request","forge":"github","number":5}}),
    ] {
        assert!(
            prepare_worktree(&repo, &trees, FIRST, &source(request), false)
                .await
                .is_err()
        );
    }
    assert_eq!(
        git(&repo, &["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        1
    );
    assert!(!trees.join("worktree").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn checkout_will_not_invoke_a_filter_configured_only_for_its_new_gitdir() {
    let (_dir, repo, trees) = fixture(None);
    fs::write(repo.join(".gitattributes"), "*.txt filter=fixture\n").unwrap();
    git(&repo, &["add", "--", ".gitattributes"]);
    git(&repo, &["commit", "-m", "Define filter attribute"]);
    let config = trees.join("filter.conf");
    let marker = trees.join("filter-ran");
    fs::write(
        &config,
        format!(
            "[filter \"fixture\"]\nsmudge = touch {}; cat\n",
            marker.display()
        ),
    )
    .unwrap();
    git(
        &repo,
        &[
            "config",
            "includeIf.gitdir:**/worktrees/unsafe.path",
            config.to_str().unwrap(),
        ],
    );
    let request = source(json!({"worktreeSlug":"unsafe"}));
    let err = prepare_worktree(&repo, &trees, FIRST, &request, false)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("external content filters"));
    assert!(!marker.exists());
    assert!(!trees.join("unsafe/tracked.txt").exists());
    assert!(
        prepare_worktree(&repo, &trees, FIRST, &request, true)
            .await
            .unwrap_err()
            .to_string()
            .contains("previously failed")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn worktree_setup_runs_only_the_trusted_preferred_config() {
    let (_dir, repo, trees) = fixture(Some(json!({"worktree":{"setup":"touch legacy-ran"}})));
    fs::write(
        repo.join("pilsner.json"),
        r#"{"trusted":true,"worktree":{"setup":"touch preferred-ran"}}"#,
    )
    .unwrap();
    git(&repo, &["add", "--", "pilsner.json"]);
    git(&repo, &["commit", "-m", "Add preferred config"]);
    let request = source(json!({"worktreeSlug":"config"}));
    let blocked = prepare_worktree(&repo, &trees, FIRST, &request, false)
        .await
        .unwrap();
    assert!(matches!(blocked.setup, SetupState::Blocked { .. }));
    assert!(!blocked.path.join("preferred-ran").exists());
    assert!(!blocked.path.join("legacy-ran").exists());
    let trusted = prepare_worktree(&repo, &trees, SECOND, &request, true)
        .await
        .unwrap();
    assert_eq!(trusted.setup, SetupState::Completed);
    assert!(trusted.path.join("preferred-ran").is_file());
    assert!(!trusted.path.join("legacy-ran").exists());
    fs::write(repo.join("pilsner.json"), "{").unwrap();
    git(&repo, &["commit", "-am", "Break preferred config"]);
    let invalid = prepare_worktree(&repo, &trees, THIRD, &request, true)
        .await
        .unwrap();
    assert!(
        matches!(invalid.setup, SetupState::Failed { error } if error.contains("pilsner.json"))
    );
    assert!(!invalid.path.join("legacy-ran").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn blocked_setup_reservation_runs_once_and_persists_completion() {
    let (_dir, repo, trees) = fixture(Some(json!({
        "worktree":{"setup":"printf 'ran\\n' >> setup-runs; test -f local.env"}
    })));
    fs::write(repo.join(".gitignore"), "local.env\n").unwrap();
    fs::write(repo.join(".worktreeinclude"), "local.env\n").unwrap();
    git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
    git(&repo, &["commit", "-m", "Include local fixture"]);
    fs::write(repo.join("local.env"), "fixture input").unwrap();
    let request = source(json!({"worktreeSlug":"allow"}));
    let blocked = prepare_worktree(&repo, &trees, FIRST, &request, false)
        .await
        .unwrap();
    assert!(matches!(blocked.setup, SetupState::Blocked { .. }));
    assert!(!blocked.path.join("local.env").exists());
    for (expected_repo, expected_path) in [
        (trees.as_path(), blocked.path.as_path()),
        (repo.as_path(), trees.as_path()),
    ] {
        assert!(
            reserve_blocked_setup(&trees, FIRST, expected_repo, expected_path)
                .await
                .is_err()
        );
    }
    assert_eq!(
        worktree_setup(&trees, FIRST).await.unwrap(),
        Some(blocked.clone())
    );

    let (first, second, existing) = tokio::join!(
        reserve_blocked_setup(&trees, FIRST, &repo, &blocked.path),
        reserve_blocked_setup(&trees, FIRST, &repo, &blocked.path),
        prepare_worktree(&repo, &trees, FIRST, &request, true),
    );
    let reservation = match (first.unwrap(), second.unwrap()) {
        (Some(reservation), None) | (None, Some(reservation)) => reservation,
        _ => panic!("exactly one caller must reserve the setup"),
    };
    assert!(matches!(
        existing.unwrap().setup,
        SetupState::Running | SetupState::Blocked { .. }
    ));
    let journal = trees
        .join(".pilsner-creation")
        .join(format!("{FIRST}.json"));
    let record: Value = serde_json::from_slice(&fs::read(journal).unwrap()).unwrap();
    assert_eq!(record["worktree"]["setup"]["status"], "running");
    assert!(!blocked.path.join("setup-runs").exists());

    let finished = tokio::spawn(reservation.run()).await.unwrap().unwrap();
    assert_eq!(finished.setup, SetupState::Completed);
    assert_eq!(
        fs::read_to_string(finished.path.join("setup-runs")).unwrap(),
        "ran\n"
    );
    assert_eq!(
        fs::read_to_string(finished.path.join("local.env")).unwrap(),
        "fixture input"
    );
    assert_eq!(
        worktree_setup(&trees, FIRST).await.unwrap(),
        Some(finished.clone())
    );
    assert!(
        reserve_blocked_setup(&trees, FIRST, &repo, &finished.path)
            .await
            .unwrap()
            .is_none()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn abandoned_reservation_and_changed_checkout_cannot_replay() {
    let (_dir, repo, trees) = fixture(Some(json!({"worktree":{"setup":"touch setup-ran"}})));
    let request = source(json!({"worktreeSlug":"reserve"}));
    let blocked = prepare_worktree(&repo, &trees, FIRST, &request, false)
        .await
        .unwrap();
    git(&blocked.path, &["checkout", "--detach"]);
    assert!(
        reserve_blocked_setup(&trees, FIRST, &repo, &blocked.path)
            .await
            .is_err()
    );
    git(&blocked.path, &["checkout", &blocked.branch]);
    let reservation = reserve_blocked_setup(&trees, FIRST, &repo, &blocked.path)
        .await
        .unwrap()
        .unwrap();
    drop(reservation);
    let interrupted = worktree_setup(&trees, FIRST).await.unwrap().unwrap();
    assert!(
        matches!(interrupted.setup, SetupState::Failed { error } if error.contains("interrupted"))
    );
    assert!(matches!(
        reserve_blocked_setup(&trees, FIRST, &repo, &blocked.path).await,
        Err(error) if error.to_string().contains("interrupted")
    ));
    assert!(!blocked.path.join("setup-ran").exists());

    let blocked = prepare_worktree(&repo, &trees, SECOND, &request, false)
        .await
        .unwrap();
    let reservation = reserve_blocked_setup(&trees, SECOND, &repo, &blocked.path)
        .await
        .unwrap()
        .unwrap();
    git(&blocked.path, &["checkout", "--detach"]);
    let failed = reservation.run().await.unwrap();
    assert!(
        matches!(&failed.setup, SetupState::Failed { error } if error.contains("original branch"))
    );
    git(&blocked.path, &["checkout", &blocked.branch]);
    assert_eq!(worktree_setup(&trees, SECOND).await.unwrap(), Some(failed));
    assert!(matches!(
        reserve_blocked_setup(&trees, SECOND, &repo, &blocked.path).await,
        Err(error) if error.to_string().contains("previously failed")
    ));
    assert!(!blocked.path.join("setup-ran").exists());
}

#[cfg(unix)]
async fn wait_for_setup(
    path: &Path,
    worker: &tokio::task::JoinHandle<pilsner_workspaces::creation::PreparedWorktree>,
) {
    // All checkouts share the preparation lock. On busy volumes the journal
    // and Git checkout can take longer than the setup command itself.
    let marker = path.join("setup-started");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    while !marker.exists() {
        assert!(
            !worker.is_finished(),
            "setup exited before publishing its marker"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "setup did not start in {}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn setup_status_does_not_duplicate_or_remove_an_interrupted_or_failed_checkout() {
    let (_dir, repo, trees) = fixture(Some(
        json!({"worktree":{"setup":["printf started > setup-started; while [ ! -e continue ]; do sleep 0.05; done", "exit 7"]}}),
    ));
    let request = source(json!({"worktreeSlug":"setup"}));
    let blocked = prepare_worktree(&repo, &trees, FIRST, &request, false)
        .await
        .unwrap();
    assert!(matches!(blocked.setup, SetupState::Blocked { .. }));
    assert!(!blocked.path.join("setup-started").exists());

    let worker = {
        let (repo, trees, request) = (repo.clone(), trees.clone(), request.clone());
        tokio::spawn(async move {
            prepare_worktree(&repo, &trees, SECOND, &request, true)
                .await
                .unwrap()
        })
    };
    let path = trees.join("setup-1");
    wait_for_setup(&path, &worker).await;
    let running = worktree_setup(&trees, SECOND).await.unwrap().unwrap();
    assert_eq!(running.setup, SetupState::Running);
    assert!(
        reserve_blocked_setup(&trees, SECOND, &repo, &path)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        prepare_worktree(&repo, &trees, SECOND, &request, true)
            .await
            .unwrap(),
        running
    );
    fs::write(path.join("continue"), "keep this local file").unwrap();
    let failed = worker.await.unwrap();
    assert!(matches!(&failed.setup, SetupState::Failed { error } if error.contains("exit 7")));
    assert!(matches!(
        reserve_blocked_setup(&trees, SECOND, &repo, &path).await,
        Err(error) if error.to_string().contains("previously failed")
    ));
    assert_eq!(
        prepare_worktree(&repo, &trees, SECOND, &request, true)
            .await
            .unwrap(),
        failed
    );
    assert_eq!(
        fs::read_to_string(path.join("continue")).unwrap(),
        "keep this local file"
    );
    assert_eq!(git(&path, &["branch", "--show-current"]), "setup-1");

    let blocked = prepare_worktree(&repo, &trees, THIRD, &request, false)
        .await
        .unwrap();
    let reservation = reserve_blocked_setup(&trees, THIRD, &repo, &blocked.path)
        .await
        .unwrap()
        .unwrap();
    let worker = tokio::spawn(async move { reservation.run().await.unwrap() });
    let interrupted = blocked.path;
    wait_for_setup(&interrupted, &worker).await;
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    assert!(
        matches!(worktree_setup(&trees, THIRD).await.unwrap().unwrap().setup, SetupState::Failed { error } if error.contains("interrupted"))
    );
    assert!(interrupted.join("setup-started").exists());
    assert!(matches!(
        reserve_blocked_setup(&trees, THIRD, &repo, &interrupted).await,
        Err(error) if error.to_string().contains("interrupted")
    ));
}

#[tokio::test]
async fn change_request_checkout_is_exact_detached_and_requires_review_before_setup() {
    let (dir, repo, trees) = fixture(Some(
        json!({"trusted":true,"worktree":{"setup":"touch setup-ran"}}),
    ));
    fs::write(repo.join(".gitignore"), "private.env\n").unwrap();
    fs::write(repo.join(".worktreeinclude"), "private.env\n").unwrap();
    git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
    git(&repo, &["commit", "-m", "Configure private local include"]);
    fs::write(repo.join("private.env"), "synthetic private data").unwrap();

    let root = dir.path().canonicalize().unwrap();
    let origin = root.join("origin.git");
    git(&root, &["init", "--bare", origin.to_str().unwrap()]);
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo, &["push", "origin", "HEAD:refs/heads/main"]);
    let author = root.join("author");
    git(
        &root,
        &[
            "clone",
            "--branch",
            "main",
            origin.to_str().unwrap(),
            author.to_str().unwrap(),
        ],
    );
    fs::write(author.join("tracked.txt"), "change request head\n").unwrap();
    git(&author, &["commit", "-am", "Change request edit"]);
    let sha = git(&author, &["rev-parse", "HEAD"]);

    git(
        &author,
        &[
            "push",
            "origin",
            "HEAD:refs/merge-requests/7/head",
            "HEAD:refs/pull/8/head",
        ],
    );
    assert!(
        !git_output(&repo, &["cat-file", "-e", &sha])
            .status
            .success()
    );
    git(
        &repo,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/merge-requests/*:refs/heads/unwanted/*",
        ],
    );
    git(&repo, &["config", "remote.origin.prune", "true"]);
    git(&repo, &["config", "remote.origin.tagOpt", "--tags"]);
    fs::write(repo.join(".git/FETCH_HEAD"), "keep this FETCH_HEAD").unwrap();
    let refs = git(&repo, &["show-ref"]);
    fs::write(repo.join("tracked.txt"), "keep local edit").unwrap();

    let request = source(json!({
        "action":"checkout","checkoutSource":{"kind":"change_request","forge":"gitlab","number":7},
        "worktreeSlug":"review",
    }));
    assert!(request.is_change_request());
    let checked = prepare_worktree(&repo, &trees, FIRST, &request, true)
        .await
        .unwrap();
    assert_eq!(checked.base_ref, sha);
    assert_eq!(checked.branch, "HEAD");
    assert!(matches!(checked.setup, SetupState::Blocked { .. }));
    assert_eq!(git(&checked.path, &["rev-parse", "HEAD"]), sha);
    assert_eq!(git(&checked.path, &["branch", "--show-current"]), "");
    assert_eq!(
        fs::read_to_string(checked.path.join("tracked.txt")).unwrap(),
        "change request head\n"
    );
    assert!(!checked.path.join("setup-ran").exists());
    assert!(!checked.path.join("private.env").exists());
    assert!(matches!(
        reserve_blocked_setup(&trees, FIRST, &repo, &checked.path).await,
        Err(error) if error.to_string().contains("change request")
    ));
    assert_eq!(
        worktree_setup(&trees, FIRST).await.unwrap(),
        Some(checked.clone())
    );

    // The remote head can move and the user can change the worktree in the
    // meantime. Retrying returns the original result and keeps both edits.
    fs::write(author.join("tracked.txt"), "advanced remote\n").unwrap();
    git(&author, &["commit", "-am", "Advance change request"]);
    git(
        &author,
        &["push", "origin", "HEAD:refs/merge-requests/7/head"],
    );
    fs::write(checked.path.join("tracked.txt"), "keep review edit").unwrap();
    let retry = prepare_worktree(&repo, &trees, FIRST, &request, true)
        .await
        .unwrap();
    assert_eq!(retry, checked);
    assert_eq!(
        fs::read_to_string(checked.path.join("tracked.txt")).unwrap(),
        "keep review edit"
    );

    let legacy = source(json!({"githubPrNumber":8}));
    assert!(legacy.is_change_request());
    let second = prepare_worktree(&repo, &trees, SECOND, &legacy, false)
        .await
        .unwrap();
    assert_eq!(git(&second.path, &["rev-parse", "HEAD"]), sha);

    assert!(
        reserve_reviewed_setup(&trees, FIRST, &repo, &checked.path, &sha)
            .await
            .is_err()
    );
    assert!(
        reserve_reviewed_setup(&trees, SECOND, &repo, &second.path, "wrong-head")
            .await
            .is_err()
    );
    git(&second.path, &["checkout", "--detach", "HEAD^"]);
    assert!(
        reserve_reviewed_setup(&trees, SECOND, &repo, &second.path, &sha)
            .await
            .is_err()
    );
    git(&second.path, &["checkout", "--detach", &sha]);
    let approved = reserve_reviewed_setup(&trees, SECOND, &repo, &second.path, &sha)
        .await
        .unwrap()
        .unwrap();
    let completed = approved.run().await.unwrap();
    assert_eq!(completed.setup, SetupState::Completed);
    assert!(second.path.join("setup-ran").exists());
    assert!(!second.path.join("private.env").exists());
    assert!(
        reserve_reviewed_setup(&trees, SECOND, &repo, &second.path, &sha)
            .await
            .unwrap()
            .is_none()
    );

    for request in [
        json!({"action":"checkout","checkoutSource":{"kind":"change_request","forge":"gitlab","number":0}}),
        json!({"action":"checkout","checkoutSource":{"kind":"change_request","forge":"gitlab","number":9_007_199_254_740_992_u64}}),
        json!({"action":"checkout","checkoutSource":{"kind":"change_request","forge":"gitlab","number":7,"projectPath":"other/project"}}),
        json!({"action":"checkout","checkoutSource":{"kind":"change_request","number":7}}),
        json!({"action":"checkout","checkoutSource":{"kind":"change_request","forge":"gitlab","number":88}}),
        json!({"action":"checkout","githubPrNumber":8,"refName":"refs/heads/main"}),
    ] {
        assert!(
            prepare_worktree(&repo, &trees, THIRD, &source(request), true)
                .await
                .is_err()
        );
    }
    assert!(serde_json::from_value::<WorktreeSource>(json!({
        "kind":"worktree","action":"checkout",
        "checkoutSource":{"kind":"change_request","forge":"gitlab","number":7,"url":"https://example.invalid"},
    })).is_err());
    assert_eq!(git(&repo, &["show-ref"]), refs);
    assert_eq!(
        fs::read_to_string(repo.join(".git/FETCH_HEAD")).unwrap(),
        "keep this FETCH_HEAD"
    );
    assert_eq!(
        fs::read_to_string(repo.join("tracked.txt")).unwrap(),
        "keep local edit"
    );
}
