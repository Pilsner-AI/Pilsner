use anyhow::{Result, ensure};
use pilsner_workspaces::merge_to_base::{MergeResult, execute, prepare};
use std::{fs, path::Path, process::Command};

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()?;
    ensure!(
        out.status.success(),
        "fixture Git: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn file(cwd: &Path, name: &str, content: &str) -> Result<()> {
    fs::write(cwd.join(name), content)?;
    Ok(())
}

fn commit(cwd: &Path, name: &str) -> Result<String> {
    git(cwd, &["add", "--all"])?;
    git(cwd, &["commit", "-qm", name])?;
    git(cwd, &["rev-parse", "HEAD"])
}

struct Repo {
    _root: tempfile::TempDir,
    base: std::path::PathBuf,
    topic: std::path::PathBuf,
    original: String,
}

fn setup() -> Result<Repo> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let base = root.join("base checkout");
    let topic = root.join("topic checkout");
    fs::create_dir(&base)?;
    git(&base, &["init", "-q", "-b", "main"])?;
    git(&base, &["config", "user.name", "Fixture"])?;
    git(&base, &["config", "user.email", "fixture@example.invalid"])?;
    file(&base, "tracked", "original\n")?;
    file(&base, ".gitignore", "ignored*\n")?;
    let original = commit(&base, "original")?;
    git(
        &base,
        &["worktree", "add", "-qb", "topic", topic.to_str().unwrap()],
    )?;
    Ok(Repo {
        _root: temp,
        base,
        topic,
        original,
    })
}

#[tokio::test]
async fn merges_into_base_without_switching_either_checkout() -> Result<()> {
    for squash in [false, true] {
        let repo = setup()?;
        file(&repo.base, "base", "base change\n")?;
        let before = commit(&repo.base, "base")?;
        file(&repo.topic, "topic", "topic change\n")?;
        let source = commit(&repo.topic, "topic")?;
        file(&repo.topic, "local", "source dirty and unchanged\n")?;
        let prepared = prepare(&repo.topic, Some("refs/remotes/origin/main"), Some("main")).await?;
        assert_eq!(prepared.target(), repo.base);
        assert_eq!(
            execute(&prepared, &[], &[], squash, true).await?,
            MergeResult::Applied
        );
        let parents = git(&repo.base, &["show", "-s", "--format=%P", "HEAD"])?;
        assert_eq!(
            parents,
            if squash {
                before
            } else {
                format!("{before} {source}")
            }
        );
        assert_eq!(
            fs::read_to_string(repo.base.join("topic"))?,
            "topic change\n"
        );
        assert_eq!(git(&repo.base, &["branch", "--show-current"])?, "main");
        assert_eq!(git(&repo.topic, &["branch", "--show-current"])?, "topic");
        assert_eq!(git(&repo.topic, &["rev-parse", "HEAD"])?, source);
        assert_eq!(
            fs::read_to_string(repo.topic.join("local"))?,
            "source dirty and unchanged\n"
        );
    }
    Ok(())
}

#[tokio::test]
async fn preserves_conflicts_in_the_base_checkout() -> Result<()> {
    for squash in [false, true] {
        let repo = setup()?;
        file(&repo.base, "tracked", "base\n")?;
        let before = commit(&repo.base, "base")?;
        file(&repo.topic, "tracked", "topic\n")?;
        let source = commit(&repo.topic, "topic")?;
        let prepared = prepare(&repo.topic, None, None).await?;
        assert_eq!(
            execute(&prepared, &[], &[], squash, true).await?,
            MergeResult::Conflict
        );
        assert_eq!(git(&repo.base, &["rev-parse", "HEAD"])?, before);
        assert!(!git(&repo.base, &["ls-files", "--unmerged"])?.is_empty());
        assert!(fs::read_to_string(repo.base.join("tracked"))?.contains("<<<<<<<"));
        assert_eq!(git(&repo.topic, &["rev-parse", "HEAD"])?, source);
        assert_eq!(fs::read_to_string(repo.topic.join("tracked"))?, "topic\n");
    }
    Ok(())
}

#[tokio::test]
async fn refuses_dirty_targets_and_preserves_ignored_collisions() -> Result<()> {
    for dirty in [
        "unstaged",
        "staged",
        "untracked",
        "ignored",
        "assume-unchanged",
    ] {
        let repo = setup()?;
        file(&repo.topic, "new", "topic new\n")?;
        file(&repo.topic, "ignored-collision", "topic ignored\n")?;
        git(&repo.topic, &["add", "-f", "ignored-collision"])?;
        commit(&repo.topic, "topic")?;
        let name = match dirty {
            "untracked" => "new",
            "ignored" => "ignored-collision",
            _ => "tracked",
        };
        file(&repo.base, name, "local content\n")?;
        if dirty == "staged" {
            git(&repo.base, &["add", "tracked"])?;
        } else if dirty == "assume-unchanged" {
            git(
                &repo.base,
                &["update-index", "--assume-unchanged", "tracked"],
            )?;
        }
        let before = git(&repo.base, &["status", "--porcelain=v1", "--ignored"])?;
        let prepared = prepare(&repo.topic, Some("main"), None).await?;
        assert!(
            execute(&prepared, &[], &[], false, false).await.is_err(),
            "{dirty}"
        );
        assert_eq!(git(&repo.base, &["rev-parse", "HEAD"])?, repo.original);
        assert_eq!(
            git(&repo.base, &["status", "--porcelain=v1", "--ignored"])?,
            before
        );
        assert_eq!(fs::read_to_string(repo.base.join(name))?, "local content\n");
    }
    let repo = setup()?;
    file(&repo.topic, "new", "topic\n")?;
    commit(&repo.topic, "topic")?;
    file(&repo.base, "ignored-safe", "keep\n")?;
    file(&repo.base, "untracked", "keep\n")?;
    let prepared = prepare(&repo.topic, Some("main"), None).await?;
    assert!(execute(&prepared, &[], &[], false, true).await.is_err());
    assert_eq!(
        execute(&prepared, &[], &[], false, false).await?,
        MergeResult::Applied
    );
    for name in ["ignored-safe", "untracked"] {
        assert_eq!(fs::read_to_string(repo.base.join(name))?, "keep\n");
    }
    Ok(())
}

#[tokio::test]
async fn binds_both_checkouts_and_refuses_external_commands() -> Result<()> {
    let repo = setup()?;
    git(
        &repo.base,
        &["update-ref", "refs/remotes/origin/main", &repo.original],
    )?;
    git(
        &repo.base,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    )?;
    assert_eq!(
        prepare(&repo.topic, Some("refs/remotes/origin/HEAD"), Some("main"))
            .await?
            .target(),
        repo.base
    );
    git(&repo.base, &["branch", "unoccupied"])?;
    assert!(
        prepare(&repo.topic, None, Some("unoccupied"))
            .await
            .is_err()
    );
    assert!(
        prepare(
            &repo.topic,
            Some("refs/heads/main"),
            Some("refs/remotes/origin/main")
        )
        .await
        .is_err()
    );
    assert!(
        prepare(&repo.topic, Some("main"), Some("-f"))
            .await
            .is_err()
    );
    file(&repo.topic, "topic", "topic\n")?;
    commit(&repo.topic, "topic")?;
    let prepared = prepare(&repo.topic, Some("main"), None).await?;
    assert!(
        execute(&prepared, &[repo.topic.join("tracked")], &[], false, true)
            .await
            .is_err()
    );
    assert!(
        execute(&prepared, &[], &[repo.base.join("tracked")], false, true)
            .await
            .is_err()
    );
    for key in [
        "filter.fixture.process",
        "merge.fixture.driver",
        "branch.main.mergeOptions",
    ] {
        git(&repo.base, &["config", key, "false"])?;
        assert!(
            execute(&prepared, &[], &[], false, true).await.is_err(),
            "{key}"
        );
        git(&repo.base, &["config", "--unset", key])?;
    }
    assert_eq!(git(&repo.base, &["rev-parse", "HEAD"])?, repo.original);
    file(&repo.topic, "topic", "topic changed\n")?;
    commit(&repo.topic, "new topic")?;
    assert!(execute(&prepared, &[], &[], false, true).await.is_err());
    let prepared = prepare(&repo.topic, Some("main"), None).await?;
    file(&repo.base, "base", "new base\n")?;
    let new_base = commit(&repo.base, "new base")?;
    assert!(execute(&prepared, &[], &[], false, true).await.is_err());
    assert_eq!(git(&repo.base, &["rev-parse", "HEAD"])?, new_base);
    Ok(())
}
