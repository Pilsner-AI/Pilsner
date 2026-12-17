use anyhow::{Result, ensure};
use pilsner_workspaces::branches::rename_current;
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let mut git = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            git.env_remove(key);
        }
    }
    let output = git
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=Rename Fixture",
            "-c",
            "user.email=rename@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "Git fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn init(root: &Path) -> Result<()> {
    git(root, &["init", "--quiet", "--initial-branch=main"])?;
    fs::write(root.join("tracked.txt"), "base\n")?;
    git(root, &["add", "tracked.txt"])?;
    git(root, &["commit", "--quiet", "-m", "Initial"])?;
    Ok(())
}

#[tokio::test]
async fn renames_a_linked_current_branch_without_touching_index_or_local_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let parent = temp.path().join("original");
    let work = temp.path().join("linked");
    fs::create_dir(&parent)?;
    init(&parent)?;
    git(
        &parent,
        &[
            "worktree",
            "add",
            "-b",
            "feature/old",
            work.to_str().unwrap(),
        ],
    )?;
    let work = work.canonicalize()?;
    fs::write(work.join("tracked.txt"), "staged\n")?;
    git(&work, &["add", "tracked.txt"])?;
    fs::write(work.join("tracked.txt"), "unstaged\n")?;
    fs::write(work.join("local.txt"), "untracked\n")?;
    let oid = git(&work, &["rev-parse", "HEAD"])?;
    let index = git(&work, &["ls-files", "--stage"])?;
    let before = git(&work, &["status", "--porcelain"])?;
    assert_eq!(
        rename_current(&work, &[], "feature/new-name").await?,
        "feature/new-name"
    );
    assert_eq!(
        git(&work, &["symbolic-ref", "HEAD"])?,
        "refs/heads/feature/new-name"
    );
    assert_eq!(git(&parent, &["symbolic-ref", "HEAD"])?, "refs/heads/main");
    assert_eq!(git(&work, &["rev-parse", "HEAD"])?, oid);
    assert_eq!(git(&work, &["ls-files", "--stage"])?, index);
    assert_eq!(git(&work, &["status", "--porcelain"])?, before);
    assert_eq!(fs::read_to_string(work.join("tracked.txt"))?, "unstaged\n");
    assert_eq!(fs::read_to_string(work.join("local.txt"))?, "untracked\n");
    assert_eq!(git(&parent, &["branch", "--list", "feature/old"])?, "");
    assert_eq!(
        rename_current(&work, &[], "feature/new-name").await?,
        "feature/new-name"
    );
    Ok(())
}

#[tokio::test]
async fn rejects_bad_slugs_existing_branches_and_detached_head() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    init(&root)?;
    git(&root, &["branch", "occupied"])?;
    let occupied = git(&root, &["rev-parse", "refs/heads/occupied"])?;
    git(
        &root,
        &["commit", "--allow-empty", "--quiet", "-m", "Different tip"],
    )?;
    let head = git(&root, &["rev-parse", "HEAD"])?;
    for name in [
        "",
        "UPPER",
        "feature//name",
        "-prefix",
        "suffix-",
        "a--b",
        "occupied",
    ] {
        assert!(rename_current(&root, &[], name).await.is_err(), "{name}");
    }
    assert_eq!(git(&root, &["symbolic-ref", "HEAD"])?, "refs/heads/main");
    assert_eq!(git(&root, &["rev-parse", "refs/heads/occupied"])?, occupied);
    assert_eq!(git(&root, &["rev-parse", "HEAD"])?, head);
    git(&root, &["switch", "--detach", "HEAD"])?;
    assert!(rename_current(&root, &[], "spare").await.is_err());
    assert!(git(&root, &["branch", "--list", "spare"])?.is_empty());
    Ok(())
}

#[tokio::test]
async fn rejects_protected_paths_external_drivers_and_an_in_progress_merge() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    init(&root)?;
    assert!(
        rename_current(&root, &["private".into()], "rename")
            .await
            .is_err()
    );
    for key in ["filter.fixture.process", "merge.fixture.driver"] {
        git(&root, &["config", key, "must-not-run"])?;
        let failure = rename_current(&root, &[], "rename").await.unwrap_err();
        assert!(!failure.to_string().contains("must-not-run"));
        git(&root, &["config", "--unset", key])?;
    }
    git(&root, &["switch", "-c", "topic"])?;
    git(
        &root,
        &["commit", "--quiet", "--allow-empty", "-m", "Topic"],
    )?;
    git(&root, &["switch", "main"])?;
    git(&root, &["merge", "--no-commit", "--no-ff", "topic"])?;
    assert!(rename_current(&root, &[], "rename").await.is_err());
    assert_eq!(git(&root, &["symbolic-ref", "HEAD"])?, "refs/heads/main");
    assert!(root.join(".git/MERGE_HEAD").exists());
    Ok(())
}
