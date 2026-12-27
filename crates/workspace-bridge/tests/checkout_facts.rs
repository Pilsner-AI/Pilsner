use pilsner_workspace_bridge::history::{checkout_facts, checkout_snapshot};
use serde_json::json;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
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
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim_end().into()
}

fn commit(root: &Path, file: &str, contents: &str) -> String {
    fs::write(root.join(file), contents).unwrap();
    git(root, &["add", "--", file]);
    git(root, &["commit", "-m", file]);
    git(root, &["rev-parse", "HEAD"])
}

fn repo() -> TempDir {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    git(root, &["init", "--initial-branch=main"]);
    git(root, &["config", "user.name", "Checkout Facts Fixture"]);
    git(root, &["config", "user.email", "facts@example.invalid"]);
    commit(root, "root", "root");
    fixture
}

fn origin(root: &Path) {
    git(
        root,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/example.git",
        ],
    );
    git(
        root,
        &["update-ref", "refs/remotes/origin/main", "refs/heads/main"],
    );
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
}

#[tokio::test]
async fn measures_against_the_true_upstream_and_stored_qualified_base() {
    let fixture = repo();
    let root = fixture.path();
    origin(root);
    git(
        root,
        &[
            "remote",
            "add",
            "upstream",
            "https://github.com/source/source.git",
        ],
    );
    git(root, &["switch", "-c", "remote-tip"]);
    let upstream = commit(root, "upstream", "their change");
    git(
        root,
        &["update-ref", "refs/remotes/upstream/review", &upstream],
    );
    git(root, &["switch", "-c", "work", "main"]);
    commit(root, "mine", "my change");
    git(
        root,
        &["branch", "--set-upstream-to=upstream/review", "work"],
    );

    let facts = checkout_facts(root, &[], Some("refs/remotes/upstream/review"))
        .await
        .unwrap();
    assert_eq!(facts["upstreamState"], "tracked");
    assert_eq!(facts["upstreamRef"], "refs/remotes/upstream/review");
    assert_eq!(facts["aheadOfOrigin"], 1);
    assert_eq!(facts["behindOfOrigin"], 1);
    assert_eq!(facts["baseRef"], "review");
    assert_eq!(facts["baseRefExact"], "refs/remotes/upstream/review");
    assert_eq!(facts["comparisonBaseRef"], "refs/remotes/upstream/review");
    assert_eq!(facts["defaultBaseRef"], "refs/remotes/origin/main");
    assert_eq!(
        facts["baseRefBranch"],
        json!({"branch":"review","remote":"upstream","isCurrent":false})
    );
    assert_eq!(facts["aheadBehind"], json!({"ahead":1,"behind":1}));
    assert!(facts["pushRemote"].is_null() && facts["pullRemote"].is_null());
    assert!(facts.get("remoteUrl").is_none() && facts.get("forgeWeb").is_none());

    let facts = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(facts["baseRefExact"], "main");
    assert_eq!(facts["comparisonBaseRef"], "refs/remotes/origin/main");
    assert_eq!(
        facts["baseRefBranch"],
        json!({"branch":"main","remote":null,"isCurrent":false})
    );
    assert_eq!(facts["aheadBehind"], json!({"ahead":1,"behind":0}));
}

#[tokio::test]
async fn distinguishes_gone_unmapped_and_never_tracked_branches() {
    let fixture = repo();
    let root = fixture.path();
    origin(root);
    git(root, &["switch", "-c", "feature"]);
    git(root, &["update-ref", "refs/remotes/origin/feature", "HEAD"]);
    git(root, &["branch", "--set-upstream-to=origin/feature"]);
    let tracked = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(tracked["upstreamState"], "tracked");
    assert_eq!(tracked["pullRemote"], "origin");
    assert_eq!(tracked["pushRemote"], "origin");

    git(root, &["update-ref", "-d", "refs/remotes/origin/feature"]);
    let gone = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(gone["upstreamState"], "gone");
    assert!(gone["upstreamRef"].is_null() && gone["aheadOfOrigin"].is_null());
    assert!(gone["pullRemote"].is_null());

    git(
        root,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/main:refs/remotes/origin/main",
        ],
    );
    let unknown = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(unknown["upstreamState"], "unknown");
    assert!(unknown["pushRemote"].is_null());

    git(
        root,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    git(root, &["branch", "--unset-upstream"]);
    let none = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(none["upstreamState"], "none");
    assert_eq!(none["firstPushRemote"], "origin");
    assert!(none["upstreamRef"].is_null());

    git(
        root,
        &["config", "branch.feature.pushRemote", "somewhere-else"],
    );
    let blocked = checkout_facts(root, &[], None).await.unwrap();
    assert!(blocked["firstPushRemote"].is_null() && blocked["pushRemote"].is_null());
}

#[tokio::test]
async fn fork_default_uses_default_branch_tracking_and_skips_current_base_counts() {
    let fixture = repo();
    let root = fixture.path();
    origin(root);
    git(
        root,
        &[
            "remote",
            "add",
            "fork/source",
            "https://gitlab.com/group/project.git",
        ],
    );
    git(root, &["switch", "-c", "fork-tip"]);
    let source = commit(root, "source", "source");
    git(
        root,
        &["update-ref", "refs/remotes/fork/source/main", &source],
    );
    git(
        root,
        &["branch", "--set-upstream-to=fork/source/main", "main"],
    );
    git(root, &["switch", "main"]);

    let facts = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(facts["defaultBaseRef"], "refs/remotes/fork/source/main");
    assert_eq!(facts["comparisonBaseRef"], "refs/remotes/fork/source/main");
    assert_eq!(
        facts["baseRefBranch"],
        json!({"branch":"main","remote":null,"isCurrent":true})
    );
    assert!(facts["aheadBehind"].is_null());
    assert_eq!(facts["behindOfOrigin"], 1);
    assert!(facts["pushRemote"].is_null());

    let facts = checkout_facts(root, &[], Some("refs/remotes/fork/source/main"))
        .await
        .unwrap();
    assert_eq!(
        facts["baseRefBranch"],
        json!({"branch":"main","remote":"fork/source","isCurrent":true})
    );
}

#[tokio::test]
async fn criss_cross_counts_exclude_commits_shared_through_either_merge_parent() {
    let fixture = repo();
    let root = fixture.path();
    origin(root);
    let base = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "-c", "left"]);
    let left = commit(root, "left", "left");
    git(root, &["switch", "-c", "right", &base]);
    let right = commit(root, "right", "right");
    git(root, &["merge", "--no-ff", "-m", "merge from left", &left]);
    let right_merge = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "left"]);
    git(
        root,
        &["merge", "--no-ff", "-m", "merge from right", &right],
    );
    git(
        root,
        &["update-ref", "refs/remotes/origin/left", &right_merge],
    );
    git(root, &["branch", "--set-upstream-to=origin/left"]);
    assert_eq!(
        git(root, &["merge-base", "--all", "HEAD", &right_merge])
            .lines()
            .count(),
        2
    );

    let facts = checkout_facts(root, &[], Some("refs/remotes/origin/left"))
        .await
        .unwrap();
    assert_eq!(facts["upstreamState"], "tracked");
    assert_eq!(facts["aheadOfOrigin"], 1);
    assert_eq!(facts["behindOfOrigin"], 1);
    let facts = checkout_facts(root, &[], Some("refs/heads/right"))
        .await
        .unwrap();
    assert_eq!(facts["aheadBehind"], json!({"ahead":1,"behind":1}));
}

#[tokio::test]
async fn rejects_redirected_or_blocked_metadata_and_does_not_advertise_bad_origins() {
    let fixture = repo();
    let root = fixture.path();
    let facts = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(facts["defaultBaseRef"], "refs/heads/main");
    assert_eq!(facts["hasRemote"], false);
    assert!(facts["firstPushRemote"].is_null());

    git(
        root,
        &[
            "remote",
            "add",
            "origin",
            "https://synthetic-secret@github.com/example/example.git",
        ],
    );
    let facts = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(facts["hasRemote"], false);
    assert!(!facts.to_string().contains("synthetic-secret"));
    assert!(
        checkout_facts(root, &[root.join(".git/config")], None)
            .await
            .is_err()
    );
    assert!(checkout_facts(root, &[], Some("main~1")).await.is_err());
}

#[tokio::test]
async fn counts_checkout_changes_from_the_merge_base() {
    let fixture = repo();
    let root = fixture.path();
    commit(root, ".gitignore", "ignored\n");
    commit(root, "staged", "old\nstay\n");
    commit(root, "unstaged", "drop\nstay\n");
    commit(root, "before", "renamed without changing content\n");
    commit(root, "blocked-tracked", "private\n");
    let base = commit(root, ".pilsner-copy-private", "private\n");
    commit(root, "base-only", "upstream\nonly\n");
    git(root, &["switch", "-c", "topic", &base]);
    commit(root, "topic-only", "mine\n");

    fs::write(root.join("staged"), "new\nstay\nmore\n").unwrap();
    git(root, &["add", "staged"]);
    git(root, &["mv", "before", "after"]);
    fs::write(root.join("unstaged"), "stay\n").unwrap();
    fs::write(root.join("new"), "one\r\ntwo").unwrap();
    fs::write(root.join("ignored"), "do not count\n").unwrap();
    fs::write(root.join("blocked-tracked"), "do not count\n").unwrap();
    fs::write(root.join(".pilsner-copy-private"), "do not count\n").unwrap();
    fs::create_dir(root.join("blocked-dir")).unwrap();
    fs::write(root.join("blocked-dir/hidden"), "do not count\n").unwrap();
    fs::create_dir(root.join(".pilsner-remove-private")).unwrap();
    fs::write(
        root.join(".pilsner-remove-private/hidden"),
        "do not count\n",
    )
    .unwrap();
    fs::write(root.join("binary"), b"\0\n\n").unwrap();
    fs::write(root.join("empty"), b"").unwrap();
    let oversized = fs::File::create(root.join("oversized")).unwrap();
    oversized.set_len(1024 * 1024 + 1).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("new", root.join("link")).unwrap();

    let facts = checkout_facts(
        root,
        &[root.join("blocked-tracked"), "blocked-dir".into()],
        Some("refs/heads/main"),
    )
    .await
    .unwrap();
    assert_eq!(facts["diffStat"], json!({"additions":5,"deletions":2}));
    assert_eq!(facts["aheadBehind"], json!({"ahead":1,"behind":1}));
    assert_eq!(facts["isDirty"], true);
}

#[tokio::test]
async fn base_branch_uses_the_selected_remote_or_cached_origin() {
    let fixture = repo();
    let root = fixture.path();
    origin(root);
    git(
        root,
        &[
            "remote",
            "add",
            "fork/source",
            "https://example.invalid/fork",
        ],
    );
    commit(root, "shared-with-fork", "one\n");
    git(
        root,
        &["update-ref", "refs/remotes/fork/source/main", "HEAD"],
    );
    commit(root, "local", "one\ntwo\n");

    let facts = checkout_facts(root, &[], Some("refs/remotes/fork/source/main"))
        .await
        .unwrap();
    assert_eq!(facts["diffStat"], json!({"additions":2,"deletions":0}));
    let facts = checkout_facts(root, &[], Some("refs/heads/main"))
        .await
        .unwrap();
    assert_eq!(facts["diffStat"], json!({"additions":3,"deletions":0}));
}

#[tokio::test]
async fn diff_stat_is_null_without_a_comparison_or_line_changes() {
    let fixture = repo();
    let root = fixture.path();
    fs::write(root.join("new"), "one\n").unwrap();
    let no_origin = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(no_origin["diffStat"], json!(null));
    assert_eq!(no_origin["isDirty"], true);
    origin(root);
    let untracked = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(untracked["diffStat"], json!({"additions":1,"deletions":0}));
    let missing = checkout_facts(root, &[], Some("refs/heads/missing"))
        .await
        .unwrap();
    assert_eq!(missing["diffStat"], json!(null));

    git(root, &["switch", "--detach"]);
    let detached = checkout_facts(root, &[], None).await.unwrap();
    assert!(detached["currentBranch"].is_null());
    assert_eq!(detached["diffStat"], json!(null));
    git(root, &["switch", "main"]);
    fs::remove_file(root.join("new")).unwrap();
    let clean = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(clean["diffStat"], json!(null));

    git(root, &["switch", "--orphan", "unrelated"]);
    commit(root, "unrelated", "one\n");
    let unrelated = checkout_facts(root, &[], Some("refs/heads/main"))
        .await
        .unwrap();
    assert_eq!(unrelated["currentBranch"], "unrelated");
    assert_eq!(unrelated["comparisonBaseRef"], "refs/heads/main");
    assert_eq!(unrelated["diffStat"], json!(null));
}

#[tokio::test]
async fn keeps_the_snapshot_when_counting_exceeds_the_read_budget() {
    let fixture = repo();
    let root = fixture.path();
    origin(root);
    commit(root, "local", "one\n");
    for n in 0..17 {
        let file = fs::File::create(root.join(format!("untracked-{n:02}"))).unwrap();
        file.set_len(1024 * 1024).unwrap();
    }

    let (facts, origin) = checkout_snapshot(root, &[], None).await.unwrap();
    assert_eq!(facts["diffStat"], json!(null));
    assert_eq!(facts["currentBranch"], "main");
    assert_eq!(facts["isDirty"], true);
    assert_eq!(facts["hasRemote"], true);
    assert!(!facts.to_string().contains("example.git"));
    assert_eq!(
        origin.as_deref(),
        Some("https://github.com/example/example.git")
    );
}

#[tokio::test]
async fn sole_named_remote_is_reported_only_with_safe_transfer_settings() {
    let fixture = repo();
    let root = fixture.path();
    origin(root);
    git(root, &["remote", "rename", "origin", "doras-mono"]);
    git(
        root,
        &["update-ref", "refs/remotes/doras-mono/main", "HEAD"],
    );
    git(root, &["branch", "--set-upstream-to=doras-mono/main"]);
    let facts = checkout_facts(root, &[], None).await.unwrap();
    assert_eq!(facts["pullRemote"], "doras-mono");
    assert_eq!(facts["pushRemote"], "doras-mono");

    git(
        root,
        &[
            "remote",
            "add",
            "other",
            "https://github.com/owner/other.git",
        ],
    );
    let ambiguous = checkout_facts(root, &[], None).await.unwrap();
    assert!(ambiguous["pullRemote"].is_null() && ambiguous["pushRemote"].is_null());
    git(root, &["remote", "remove", "other"]);
    git(
        root,
        &[
            "config",
            "remote.doras-mono.pushurl",
            "https://github.com/owner/other.git",
        ],
    );
    let redirected = checkout_facts(root, &[], None).await.unwrap();
    assert!(redirected["pullRemote"].is_null() && redirected["pushRemote"].is_null());
}
