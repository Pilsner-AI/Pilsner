use pilsner_workspaces::discard::discard;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_LITERAL_PATHSPECS", "1")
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
    String::from_utf8(output.stdout).unwrap()
}

fn repo() -> TempDir {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    git(root, &["init", "--initial-branch=main"]);
    git(root, &["config", "user.name", "Discard Fixture"]);
    git(root, &["config", "user.email", "discard@example.invalid"]);
    for name in ["tracked", "other", "gone", "staged"] {
        fs::write(root.join(name), "original\n").unwrap();
    }
    fs::write(root.join(".gitignore"), "ignore*").unwrap();
    git(root, &["add", "--", "."]);
    git(root, &["commit", "-m", "fixture"]);
    fixture
}

fn content(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).unwrap()
}

fn paths(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn stashes(root: &Path) -> String {
    git(root, &["stash", "list", "--format=%gs"])
}

#[tokio::test]
async fn discards_selected_tracked_and_untracked_files_into_one_recoverable_stash() {
    let fixture = repo();
    let root = fixture.path();
    fs::write(root.join("staged"), "staged bytes\n").unwrap();
    fs::write(root.join("new"), "new staged\n").unwrap();
    git(root, &["add", "--", "staged", "new"]);
    fs::write(root.join("staged"), "unstaged bytes\n").unwrap();
    fs::write(root.join("tracked"), "working bytes\n").unwrap();
    fs::write(root.join("other"), "keep working\n").unwrap();
    fs::write(root.join("other-untracked"), "keep untracked\n").unwrap();
    fs::write(root.join("untracked"), "recover untracked\n").unwrap();
    fs::remove_file(root.join("gone")).unwrap();

    discard(
        root,
        &[],
        &paths(&["tracked", "staged", "gone", "new", "untracked"]),
    )
    .await
    .unwrap();
    for path in ["tracked", "staged", "gone"] {
        assert_eq!(content(root, path), "original\n");
    }
    for path in ["new", "untracked"] {
        assert!(!root.join(path).exists());
    }
    assert_eq!(content(root, "other"), "keep working\n");
    assert_eq!(content(root, "other-untracked"), "keep untracked\n");
    let stash = stashes(root);
    assert_eq!(stash.lines().count(), 1);
    assert!(stash.contains("pilsner-discard: selected files"));

    git(root, &["stash", "apply", "--index", "stash@{0}"]);
    assert_eq!(content(root, "tracked"), "working bytes\n");
    assert_eq!(content(root, "staged"), "unstaged bytes\n");
    assert_eq!(git(root, &["show", ":staged"]), "staged bytes\n");
    assert_eq!(git(root, &["show", ":new"]), "new staged\n");
    assert!(!root.join("gone").exists());
    assert_eq!(content(root, "untracked"), "recover untracked\n");
    assert_eq!(content(root, "other"), "keep working\n");
    assert_eq!(content(root, "other-untracked"), "keep untracked\n");
}

#[cfg(unix)]
#[tokio::test]
async fn pathspec_and_option_punctuation_are_literal() {
    let fixture = repo();
    let root = fixture.path();
    for name in ["file[1]", "file1", ":(glob)*", "--all", "keep"] {
        fs::write(root.join(name), name).unwrap();
    }
    discard(root, &[], &paths(&["file[1]", ":(glob)*", "--all"]))
        .await
        .unwrap();
    for path in ["file[1]", ":(glob)*", "--all"] {
        assert!(!root.join(path).exists());
    }
    assert_eq!(content(root, "file1"), "file1");
    assert_eq!(content(root, "keep"), "keep");
    let saved = git(root, &["ls-tree", "-r", "--name-only", "stash@{0}^3"]);
    assert_eq!(
        saved.lines().collect::<Vec<_>>(),
        ["--all", ":(glob)*", "file[1]"]
    );
}

#[tokio::test]
async fn rejects_entire_batch_for_unknown_ignored_protected_or_unrelated_staged_files() {
    let fixture = repo();
    let root = fixture.path();
    fs::write(root.join("tracked"), "keep edits").unwrap();
    fs::write(root.join("ignored.txt"), "keep ignored").unwrap();
    fs::create_dir(root.join("directory")).unwrap();
    fs::write(root.join("directory/file"), "keep nested").unwrap();
    for path in [
        "missing",
        "ignored.txt",
        "other",
        "directory",
        "../outside",
        "/absolute",
        "directory/./file",
        "directory//file",
        "directory/../tracked",
        ".git/config",
        ".GIT/config",
        "git~1/config",
    ] {
        assert!(
            discard(root, &[], &paths(&["tracked", path]))
                .await
                .is_err(),
            "{path}"
        );
    }
    assert!(
        discard(root, &["directory".into()], &paths(&["tracked"]))
            .await
            .is_err()
    );
    assert!(
        discard(root, &[], &paths(&["tracked", "tracked"]))
            .await
            .is_err()
    );
    fs::write(root.join("other"), "keep staging").unwrap();
    git(root, &["add", "--", "other"]);
    let error = discard(root, &[], &paths(&["tracked"])).await.unwrap_err();
    assert!(error.to_string().contains("Unstage unrelated files"));
    assert_eq!(git(root, &["show", ":other"]), "keep staging");
    git(root, &["restore", "--staged", "--", "other"]);
    git(root, &["rm", "--", "gone"]);
    assert!(
        discard(root, &[], &paths(&["tracked", "gone", "directory/file"]))
            .await
            .is_err()
    );
    assert!(stashes(root).is_empty());
    assert_eq!(
        git(root, &["diff", "--cached", "--name-status"]),
        "D\tgone\n"
    );
    assert_eq!(content(root, "directory/file"), "keep nested");
    assert_eq!(content(root, "tracked"), "keep edits");
    assert_eq!(content(root, "ignored.txt"), "keep ignored");
}

#[tokio::test]
async fn staged_deletion_and_working_edit_round_trip_through_the_recovery_stash() {
    let fixture = repo();
    let root = fixture.path();
    fs::write(root.join("tracked"), "working edit").unwrap();
    fs::write(root.join("other"), "untouched").unwrap();
    git(root, &["rm", "--", "gone"]);
    let before = git(root, &["status", "--porcelain"]);
    discard(root, &[], &paths(&["tracked", "gone"]))
        .await
        .unwrap();
    assert_eq!(content(root, "gone"), "original\n");
    assert_eq!(content(root, "tracked"), "original\n");
    assert_eq!(content(root, "other"), "untouched");
    assert_eq!(git(root, &["status", "--porcelain"]), " M other\n");
    assert_eq!(stashes(root).lines().count(), 1);
    git(root, &["stash", "apply", "--index", "stash@{0}"]);
    assert_eq!(git(root, &["status", "--porcelain"]), before);
    assert!(!root.join("gone").exists());
    assert_eq!(content(root, "tracked"), "working edit");
    assert_eq!(content(root, "other"), "untouched");
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_links_nested_git_and_external_content_transforms() {
    use std::os::unix::fs::symlink;
    let fixture = repo();
    let root = fixture.path();
    fs::write(root.join("tracked"), "keep changed").unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    git(&root.join("nested"), &["init"]);
    fs::write(root.join("nested/file"), "keep nested").unwrap();
    symlink(root.join("tracked"), root.join("link")).unwrap();
    symlink(root.join("nested"), root.join("alias")).unwrap();
    fs::hard_link(root.join("other"), root.join("hardlink")).unwrap();
    for path in ["nested/file", "alias/file", "link", "hardlink"] {
        assert!(discard(root, &[], &paths(&[path])).await.is_err(), "{path}");
    }
    for (key, value) in [
        ("filter.fixture.clean", "false"),
        ("merge.fixture.driver", "false"),
        ("core.autocrlf", "true"),
    ] {
        git(root, &["config", key, value]);
        assert!(
            discard(root, &[], &paths(&["tracked"])).await.is_err(),
            "{key}"
        );
        git(root, &["config", "--unset", key]);
    }
    fs::write(root.join(".gitattributes"), "tracked text eol=lf\n").unwrap();
    assert!(discard(root, &[], &paths(&["tracked"])).await.is_err());
    assert!(stashes(root).is_empty());
    assert_eq!(content(root, "tracked"), "keep changed");
}

#[tokio::test]
async fn no_mutation_during_active_operations_or_without_a_head_commit() {
    let fixture = repo();
    let root = fixture.path();
    fs::write(root.join("tracked"), "keep changed").unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);
    fs::write(root.join(".git/MERGE_HEAD"), &head).unwrap();
    assert!(discard(root, &[], &paths(&["tracked"])).await.is_err());
    assert_eq!(content(root, ".git/MERGE_HEAD"), head);
    assert!(stashes(root).is_empty());

    let unborn = tempfile::tempdir().unwrap();
    git(unborn.path(), &["init"]);
    fs::write(unborn.path().join("new"), "keep new").unwrap();
    assert!(discard(unborn.path(), &[], &paths(&["new"])).await.is_err());
    assert_eq!(content(unborn.path(), "new"), "keep new");
    assert!(stashes(unborn.path()).is_empty());
}

#[tokio::test]
async fn redirected_stash_ref_is_refused_without_touching_a_live_branch() {
    let fixture = repo();
    let root = fixture.path();
    let head = git(root, &["rev-parse", "HEAD"]);
    fs::write(root.join("tracked"), "keep edited").unwrap();
    git(root, &["symbolic-ref", "refs/stash", "refs/heads/main"]);
    assert!(discard(root, &[], &paths(&["tracked"])).await.is_err());
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(content(root, "tracked"), "keep edited");
}
