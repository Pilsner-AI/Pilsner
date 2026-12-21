use pilsner_workspaces::merge::{MergeResult, from_base};
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn commit(root: &Path, path: &str, text: &str) -> String {
    fs::write(root.join(path), text).unwrap();
    git(root, &["add", "-f", "--", path]);
    git(root, &["commit", "-m", path]);
    git(root, &["rev-parse", "HEAD"])
}

fn repo() -> TempDir {
    let fixture = tempfile::tempdir().unwrap();
    git(fixture.path(), &["init", "--initial-branch=main"]);
    git(fixture.path(), &["config", "user.name", "Merge Fixture"]);
    git(
        fixture.path(),
        &["config", "user.email", "merge@example.invalid"],
    );
    commit(fixture.path(), "common.txt", "common\n");
    fixture
}

#[tokio::test]
async fn fast_forward_and_divergent_merge_use_regular_git_history() {
    let fixture = repo();
    let root = fixture.path();
    git(root, &["switch", "-c", "feature"]);
    git(root, &["switch", "main"]);
    let base = commit(root, "base.txt", "base\n");
    git(root, &["switch", "feature"]);
    assert_eq!(
        from_base(root, &[], None, None, true).await.unwrap(),
        MergeResult::Applied
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);

    let ours = commit(root, "feature.txt", "feature\n");
    git(root, &["switch", "main"]);
    let theirs = commit(root, "more.txt", "more\n");
    git(root, &["switch", "feature"]);
    assert_eq!(
        from_base(root, &[], Some("refs/heads/main"), Some("main"), true)
            .await
            .unwrap(),
        MergeResult::Applied,
    );
    assert_eq!(
        git(root, &["show", "-s", "--format=%P", "HEAD"]),
        format!("{ours} {theirs}")
    );
    assert_eq!(git(root, &["branch", "--show-current"]), "feature");
    assert_eq!(git(root, &["rev-parse", "main"]), theirs);
}

#[tokio::test]
async fn exact_cached_refs_win_over_display_names_but_stored_mismatches_fail() {
    let fixture = repo();
    let root = fixture.path();
    git(root, &["switch", "-c", "feature"]);
    let ours = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "main"]);
    let local = commit(root, "local-only", "not selected\n");
    git(root, &["switch", "-c", "cached-tip"]);
    let cached = commit(root, "cached", "selected\n");
    git(root, &["update-ref", "refs/remotes/upstream/main", &cached]);
    git(root, &["switch", "feature"]);
    for request in [
        "refs/heads/main",
        "refs/remotes/origin/main",
        "main~1",
        "main@{1}",
        "refs/tags/main",
        &local,
    ] {
        assert!(
            from_base(
                root,
                &[],
                Some("refs/remotes/upstream/main"),
                Some(request),
                true
            )
            .await
            .is_err()
        );
        assert_eq!(git(root, &["rev-parse", "HEAD"]), ours);
    }
    assert_eq!(
        from_base(
            root,
            &[],
            Some("refs/remotes/upstream/main"),
            Some("main"),
            true
        )
        .await
        .unwrap(),
        MergeResult::Applied,
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), cached);
}

#[tokio::test]
async fn bare_origin_base_uses_the_most_ahead_cached_or_local_tip() {
    let fixture = repo();
    let root = fixture.path();
    git(root, &["switch", "-c", "feature"]);
    git(root, &["switch", "main"]);
    commit(root, "local-ahead", "local\n");
    git(root, &["switch", "-c", "cached-tip", "feature"]);
    commit(root, "remote-ahead-1", "remote 1\n");
    let cached = commit(root, "remote-ahead-2", "remote 2\n");
    git(root, &["update-ref", "refs/remotes/origin/main", &cached]);
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    git(root, &["switch", "feature"]);
    assert_eq!(
        from_base(root, &[], None, Some("main"), true)
            .await
            .unwrap(),
        MergeResult::Applied
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), cached);
    assert!(!root.join("local-ahead").exists());
    git(root, &["switch", "-c", "managed", "feature~2"]);
    assert!(
        from_base(root, &[], None, Some("refs/remotes/origin/HEAD"), true)
            .await
            .is_err()
    );
    assert!(
        from_base(
            root,
            &[],
            Some("refs/remotes/origin/HEAD"),
            Some("refs/heads/main"),
            true
        )
        .await
        .is_err()
    );
    assert_eq!(
        from_base(
            root,
            &[],
            Some("refs/remotes/origin/HEAD"),
            Some("main"),
            true
        )
        .await
        .unwrap(),
        MergeResult::Applied,
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), cached);
}

#[tokio::test]
async fn conflicts_are_typed_and_preserved_for_manual_resolution() {
    let fixture = repo();
    let root = fixture.path();
    git(root, &["switch", "-c", "feature"]);
    let ours = commit(root, "common.txt", "ours\n");
    git(root, &["switch", "main"]);
    let theirs = commit(root, "common.txt", "theirs\n");
    git(root, &["switch", "feature"]);
    assert_eq!(
        from_base(root, &[], None, Some("refs/heads/main"), true)
            .await
            .unwrap(),
        MergeResult::Conflict,
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), ours);
    assert_eq!(git(root, &["rev-parse", "MERGE_HEAD"]), theirs);
    assert!(!git(root, &["ls-files", "--unmerged"]).is_empty());
    let contents = fs::read_to_string(root.join("common.txt")).unwrap();
    assert!(
        contents.contains("<<<<<<<") && contents.contains("ours") && contents.contains("theirs")
    );
    assert!(
        from_base(root, &[], None, Some("main"), false)
            .await
            .is_err()
    );
    assert_eq!(git(root, &["rev-parse", "MERGE_HEAD"]), theirs);
}

#[tokio::test]
async fn blocked_roots_external_drivers_and_active_operations_deny_without_merging() {
    let fixture = repo();
    let root = fixture.path();
    git(root, &["switch", "-c", "feature"]);
    let ours = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "main"]);
    commit(root, "incoming.txt", "base\n");
    git(root, &["switch", "feature"]);
    assert!(
        from_base(root, &["protected".into()], None, Some("main"), true)
            .await
            .is_err()
    );
    for (key, value) in [
        ("merge.demo.driver", "exit 42"),
        ("filter.demo.smudge", "exit 42"),
        ("branch.feature.mergeOptions", "--squash"),
        ("diff.demo.textconv", "exit 42"),
        ("core.alternateRefsCommand", "exit 42"),
        ("core.sparseCheckout", "true"),
    ] {
        git(root, &["config", key, value]);
        assert!(
            from_base(root, &[], None, Some("main"), true)
                .await
                .is_err(),
            "{key}"
        );
        git(root, &["config", "--unset", key]);
    }
    git(root, &["update-index", "--assume-unchanged", "common.txt"]);
    assert!(
        from_base(root, &[], None, Some("main"), false)
            .await
            .is_err()
    );
    git(
        root,
        &["update-index", "--no-assume-unchanged", "common.txt"],
    );
    fs::write(root.join(".git/CHERRY_PICK_HEAD"), format!("{ours}\n")).unwrap();
    assert!(
        from_base(root, &[], None, Some("main"), false)
            .await
            .is_err()
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), ours);
    assert!(!root.join("incoming.txt").exists());
}

#[tokio::test]
async fn clean_option_and_git_protection_preserve_local_untracked_and_ignored_files() {
    for divergent in [false, true] {
        let fixture = repo();
        let root = fixture.path();
        commit(root, ".gitignore", "ignored.txt\n");
        git(root, &["switch", "-c", "feature"]);
        if divergent {
            commit(root, "divergence", "ours\n");
        }
        let ours = git(root, &["rev-parse", "HEAD"]);
        git(root, &["switch", "main"]);
        commit(root, "ignored.txt", "tracked on base\n");
        git(root, &["switch", "feature"]);

        fs::write(root.join("ignored.txt"), "keep ignored\n").unwrap();
        fs::write(root.join("untracked.txt"), "keep untracked\n").unwrap();
        git(root, &["config", "status.showUntrackedFiles", "no"]);
        let clean_error = from_base(root, &[], None, Some("main"), true)
            .await
            .unwrap_err();
        assert!(clean_error.to_string().contains("uncommitted"));
        assert!(
            from_base(root, &[], None, Some("main"), false)
                .await
                .is_err()
        );
        assert_eq!(git(root, &["rev-parse", "HEAD"]), ours);
        assert_eq!(
            fs::read_to_string(root.join("ignored.txt")).unwrap(),
            "keep ignored\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("untracked.txt")).unwrap(),
            "keep untracked\n"
        );

        fs::remove_file(root.join("ignored.txt")).unwrap();
        assert_eq!(
            from_base(root, &[], None, Some("main"), false)
                .await
                .unwrap(),
            MergeResult::Applied,
        );
        assert_eq!(
            fs::read_to_string(root.join("untracked.txt")).unwrap(),
            "keep untracked\n"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn configured_hooks_signing_and_autostash_are_not_run() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = repo();
    let root = fixture.path();
    git(root, &["switch", "-c", "feature"]);
    commit(root, "ours", "ours\n");
    git(root, &["switch", "main"]);
    commit(root, "theirs", "theirs\n");
    git(root, &["switch", "feature"]);
    for hook in ["pre-merge-commit", "post-merge", "commit-msg"] {
        let path = root.join(".git/hooks").join(hook);
        fs::write(&path, "#!/bin/sh\ntouch hook-ran\nexit 77\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    git(root, &["config", "commit.gpgSign", "true"]);
    git(root, &["config", "merge.verifySignatures", "true"]);
    git(root, &["config", "merge.autoStash", "true"]);
    git(root, &["config", "rerere.enabled", "true"]);
    fs::write(root.join("common.txt"), "keep dirty\n").unwrap();
    assert_eq!(
        from_base(root, &[], None, Some("main"), false)
            .await
            .unwrap(),
        MergeResult::Applied,
    );
    assert!(!root.join("hook-ran").exists());
    assert_eq!(
        fs::read_to_string(root.join("common.txt")).unwrap(),
        "keep dirty\n"
    );
    assert_eq!(git(root, &["stash", "list"]), "");
}
