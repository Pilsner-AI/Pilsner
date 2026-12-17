use anyhow::{Result, ensure};
use pilsner_workspaces::stash::execute;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(name);
        }
    }
    let output = cmd
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=Stash Fixture",
            "-c",
            "user.email=stash@example.invalid",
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
    git(root, &["config", "user.name", "Stash Fixture"])?;
    git(root, &["config", "user.email", "stash@example.invalid"])?;
    fs::write(root.join("tracked.txt"), "base\n")?;
    git(root, &["add", "tracked.txt"])?;
    git(root, &["commit", "--quiet", "-m", "Initial"])?;
    Ok(())
}

fn request(root: &Path, op: &str) -> Value {
    json!({"cwd":root,"requestId":"fixture","type":format!("stash_{op}_request")})
}

#[tokio::test]
async fn saves_staged_and_untracked_work_and_lists_real_indices() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    init(&root)?;
    fs::write(root.join("tracked.txt"), "changed\n")?;
    git(&root, &["add", "tracked.txt"])?;
    fs::write(root.join("untracked.txt"), "content\n")?;
    let mut save = request(&root, "save");
    save["branch"] = json!("feature/test");
    let saved = execute(&root, &[], &save).await?;
    assert_eq!(
        saved,
        json!({"cwd":root,"requestId":"fixture","success":true,"error":null})
    );
    assert!(!root.join("untracked.txt").exists());
    assert_eq!(fs::read_to_string(root.join("tracked.txt"))?, "base\n");

    fs::write(root.join("tracked.txt"), "manual\n")?;
    git(&root, &["stash", "push", "-m", "manual fixture"])?;
    let mut list = request(&root, "list");
    let filtered = execute(&root, &[], &list).await?;
    assert_eq!(
        filtered["entries"],
        json!([{"index":1,"message":"On main: paseo-auto-stash: feature/test",
        "branch":"feature/test","isPaseo":true}])
    );
    list["paseoOnly"] = json!(false);
    let all = execute(&root, &[], &list).await?;
    assert_eq!(
        all["entries"][0],
        json!({"index":0,"message":"On main: manual fixture","branch":null,"isPaseo":false})
    );

    let mut pop = request(&root, "pop");
    pop["stashIndex"] = json!(1);
    let restored = execute(&root, &[], &pop).await?;
    assert_eq!(restored["success"], true, "{restored}");
    assert_eq!(fs::read_to_string(root.join("tracked.txt"))?, "changed\n");
    assert_eq!(fs::read_to_string(root.join("untracked.txt"))?, "content\n");
    assert_eq!(
        execute(&root, &[], &request(&root, "list")).await?["entries"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn conflicts_keep_the_stash_instead_of_dropping_it() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    init(&root)?;
    fs::write(root.join("tracked.txt"), "stashed\n")?;
    assert_eq!(
        execute(&root, &[], &request(&root, "save")).await?["success"],
        true
    );
    let original = git(&root, &["rev-parse", "refs/stash"])?;
    fs::write(root.join("tracked.txt"), "competing\n")?;
    git(&root, &["commit", "-am", "Competing change"])?;
    let mut pop = request(&root, "pop");
    pop["stashIndex"] = json!(0);
    let response = execute(&root, &[], &pop).await?;
    assert_eq!(response["success"], false);
    assert_eq!(response["error"]["code"], "MERGE_CONFLICT");
    assert_eq!(git(&root, &["rev-parse", "refs/stash"])?, original);
    assert!(!git(&root, &["ls-files", "--unmerged"])?.is_empty());
    Ok(())
}

#[tokio::test]
async fn refuses_protected_descendants_and_external_drivers_before_mutating() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    init(&root)?;
    fs::write(root.join("tracked.txt"), "unchanged on refusal\n")?;
    let save = request(&root, "save");
    let result = execute(&root, &[root.join("protected")], &save).await?;
    assert_eq!(result["error"]["code"], "NOT_ALLOWED");

    for key in [
        "filter.fixture.clean",
        "merge.fixture.driver",
        "diff.fixture.textconv",
    ] {
        git(&root, &["config", key, "must-not-run"])?;
        let result = execute(&root, &[], &save).await?;
        assert_eq!(result["error"]["code"], "NOT_ALLOWED", "{key}: {result}");
        assert!(!result.to_string().contains("must-not-run"));
        git(&root, &["config", "--unset", key])?;
    }
    assert_eq!(
        fs::read_to_string(root.join("tracked.txt"))?,
        "unchanged on refusal\n"
    );
    assert!(git(&root, &["stash", "list"])?.is_empty());
    let mut pop = request(&root, "pop");
    for index in [json!(0), json!(-1), json!("stash@{0}")] {
        pop["stashIndex"] = index;
        assert_eq!(
            execute(&root, &[], &pop).await?["error"]["code"],
            "NOT_ALLOWED"
        );
    }
    Ok(())
}
