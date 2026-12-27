use super::*;
use std::{fs, process::Command};
use tempfile::TempDir;

const URL: &str = "https://github.com/owner/project.git";
const HOST: &str = "github.com";
const REPO: &str = "owner/project";

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            },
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
    String::from_utf8(out.stdout).unwrap().trim_end().into()
}

fn commit(root: &Path, file: &str, text: &str) -> String {
    fs::write(root.join(file), text).unwrap();
    git(root, &["add", "-f", "--", file]);
    git(root, &["commit", "-m", file]);
    git(root, &["rev-parse", "HEAD"])
}

struct Fixture {
    _dir: TempDir,
    local: PathBuf,
    remote: PathBuf,
    clone: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("local");
        let remote = dir.path().join("remote");
        let clone = dir.path().join("peer");
        git(
            dir.path(),
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                remote.to_str().unwrap(),
            ],
        );
        git(
            dir.path(),
            &[
                "clone",
                "--no-local",
                remote.to_str().unwrap(),
                local.to_str().unwrap(),
            ],
        );
        for (key, value) in [
            ("user.name", "Transfer Fixture"),
            ("user.email", "fixture@example.invalid"),
        ] {
            git(&local, &["config", key, value]);
        }
        commit(&local, "base", "base");
        git(&local, &["push", "origin", "main"]);
        git(
            dir.path(),
            &[
                "clone",
                "--no-local",
                remote.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        for (key, value) in [
            ("user.name", "Transfer Fixture"),
            ("user.email", "fixture@example.invalid"),
        ] {
            git(&clone, &["config", key, value]);
        }
        git(&local, &["remote", "set-url", "origin", URL]);
        Self {
            _dir: dir,
            local,
            remote,
            clone,
        }
    }

    async fn prepare(&self, direction: Direction) -> Result<PreparedTransfer> {
        prepare(&self.local, &[], URL, HOST, REPO, direction).await
    }

    async fn execute(&self, prepared: &PreparedTransfer) -> Result<()> {
        execute_with(prepared, Transport(Some(self.remote.to_str().unwrap()))).await
    }

    fn publish(&self, path: &str, text: &str) -> String {
        let oid = commit(&self.clone, path, text);
        git(&self.clone, &["push", "origin", "main"]);
        oid
    }
}

#[test]
fn origins_must_use_exact_approved_hosts_and_project_paths() {
    for url in [
        "http://github.com/owner/project",
        "git://github.com/owner/project",
        "git@github.com.attacker.invalid:owner/project",
        "https://github.com/another/project",
        "https://secret@github.com/owner/project",
        "https://github.com/owner/../project",
        "https://github.com:444/owner/project",
        "ssh://-oProxyCommand=test@github.com/owner/project",
        "ssh://git@github.com/owner/%70roject",
        "ext::anything",
    ] {
        assert!(validate_url(url, HOST, REPO).is_err(), "{url}");
    }
    for url in [
        URL,
        "git@github.com:owner/project.git",
        "ssh://git@ssh.github.com:443/owner/project.git",
    ] {
        assert!(validate_url(url, HOST, REPO).is_ok(), "{url}");
    }
}

#[tokio::test]
async fn push_updates_only_the_prepared_branch_and_records_tracking_once() {
    let fixture = Fixture::new();
    let root = &fixture.local;
    git(root, &["switch", "-c", "feature/topic"]);
    let head = commit(root, "feature", "feature");
    git(root, &["tag", "must-not-push"]);
    let prepared = fixture.prepare(Direction::Push).await.unwrap();
    assert_eq!(
        prepared.identity(),
        json!({
            "operation":"push","host":HOST,"repository":REPO,"branch":"feature/topic","headSha":head,
        })
    );
    recheck(&prepared).await.unwrap();
    fixture.execute(&prepared).await.unwrap();
    assert!(fixture.execute(&prepared).await.is_err());
    assert_eq!(
        git(&fixture.remote, &["rev-parse", "refs/heads/feature/topic"]),
        head
    );
    assert_eq!(
        git(root, &["rev-parse", "refs/remotes/origin/feature/topic"]),
        head
    );
    assert_eq!(
        git(root, &["config", "branch.feature/topic.remote"]),
        "origin"
    );
    assert_eq!(
        git(root, &["config", "branch.feature/topic.merge"]),
        "refs/heads/feature/topic"
    );
    assert!(git(&fixture.remote, &["tag", "--list"]).is_empty());
}

#[tokio::test]
async fn pull_fast_forwards_the_checked_out_branch_and_leaves_unrelated_files() {
    let fixture = Fixture::new();
    let root = &fixture.local;
    let base = git(root, &["rev-parse", "HEAD"]);
    let remote = fixture.publish("upstream", "incoming");
    let prepared = fixture.prepare(Direction::Pull).await.unwrap();
    assert_eq!(prepared.identity()["trackingSha"], base);
    fs::write(root.join("keep-untracked"), "keep").unwrap();
    fixture.execute(&prepared).await.unwrap();
    assert_eq!(git(root, &["rev-parse", "HEAD"]), remote);
    assert_eq!(
        git(root, &["rev-parse", "refs/remotes/origin/main"]),
        remote
    );
    assert_eq!(
        fs::read_to_string(root.join("keep-untracked")).unwrap(),
        "keep"
    );
    assert_eq!(
        fs::read_to_string(root.join("upstream")).unwrap(),
        "incoming"
    );
}

#[tokio::test]
async fn pull_refuses_ignored_collisions_dirty_tracked_and_diverged_history() {
    let fixture = Fixture::new();
    let root = &fixture.local;
    let base = git(root, &["rev-parse", "HEAD"]);
    let remote = fixture.publish("incoming", "remote copy");
    fs::write(root.join(".git/info/exclude"), "/incoming\n").unwrap();
    fs::write(root.join("incoming"), "keep ignored").unwrap();
    let prepared = fixture.prepare(Direction::Pull).await.unwrap();
    assert!(
        fixture
            .execute(&prepared)
            .await
            .unwrap_err()
            .to_string()
            .contains("ignored")
    );
    assert_eq!(
        fs::read_to_string(root.join("incoming")).unwrap(),
        "keep ignored"
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(root, &["rev-parse", "refs/remotes/origin/main"]), base);
    fs::remove_file(root.join("incoming")).unwrap();
    fs::write(root.join("base"), "keep dirty").unwrap();
    assert!(fixture.prepare(Direction::Pull).await.is_err());
    git(root, &["add", "--", "base"]);
    git(root, &["commit", "-m", "local divergence"]);
    let local = git(root, &["rev-parse", "HEAD"]);
    let prepared = fixture.prepare(Direction::Pull).await.unwrap();
    assert!(
        fixture
            .execute(&prepared)
            .await
            .unwrap_err()
            .to_string()
            .contains("fast-forward")
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), local);
    let prepared = fixture.prepare(Direction::Push).await.unwrap();
    assert!(fixture.execute(&prepared).await.is_err());
    assert_eq!(
        git(&fixture.remote, &["rev-parse", "refs/heads/main"]),
        remote
    );
}

#[tokio::test]
async fn prepare_and_recheck_reject_redirects_changed_refs_and_protected_roots() {
    let fixture = Fixture::new();
    let root = &fixture.local;
    assert!(
        prepare(root, &["nested".into()], URL, HOST, REPO, Direction::Push)
            .await
            .is_err()
    );
    for (key, value) in [
        (
            "url.https://redirect.invalid/.insteadOf",
            "https://github.com/",
        ),
        ("remote.origin.pushurl", "https://github.com/owner/project"),
        ("remote.origin.receivepack", "danger"),
        ("credential.helper", "!false"),
        ("http.sslVerify", "false"),
        ("branch.main.mergeOptions", "--squash"),
    ] {
        git(root, &["config", key, value]);
        assert!(fixture.prepare(Direction::Push).await.is_err(), "{key}");
        git(root, &["config", "--unset", key]);
    }
    let prepared = fixture.prepare(Direction::Push).await.unwrap();
    git(root, &["switch", "-c", "changed"]);
    assert!(recheck(&prepared).await.is_err());
}

#[tokio::test]
async fn sole_named_remote_uses_its_tracking_ref_and_rechecks_remote_config() {
    let fixture = Fixture::new();
    let root = &fixture.local;
    let name = "doras-mono";
    git(root, &["remote", "rename", "origin", name]);
    let prepare = |direction| prepare_remote(root, &[], name, URL, HOST, REPO, direction);
    let incoming = fixture.publish("named-upstream", "incoming");
    let pull = prepare(Direction::Pull).await.unwrap();
    assert_eq!(pull.identity()["remote"], name);
    git(
        root,
        &[
            "remote",
            "add",
            "other",
            "https://github.com/owner/other.git",
        ],
    );
    assert!(recheck(&pull).await.is_err());
    assert!(prepare(Direction::Pull).await.is_err());
    git(root, &["remote", "remove", "other"]);
    git(root, &["config", "remote.doras-mono.pushurl", URL]);
    assert!(recheck(&pull).await.is_err());
    assert!(prepare(Direction::Pull).await.is_err());
    git(root, &["config", "--unset", "remote.doras-mono.pushurl"]);
    recheck(&pull).await.unwrap();
    fixture.execute(&pull).await.unwrap();
    assert_eq!(
        git(root, &["rev-parse", "refs/remotes/doras-mono/main"]),
        incoming
    );
    let local = commit(root, "named-local", "outgoing");
    let push = prepare(Direction::Push).await.unwrap();
    fixture.execute(&push).await.unwrap();
    assert_eq!(
        git(&fixture.remote, &["rev-parse", "refs/heads/main"]),
        local
    );
    assert_eq!(
        git(root, &["rev-parse", "refs/remotes/doras-mono/main"]),
        local
    );

    git(&fixture.clone, &["fetch", "origin"]);
    git(&fixture.clone, &["merge", "--ff-only", "origin/main"]);
    let local = commit(root, "local-diverged", "keep");
    let diverged = fixture.publish("named-diverged", "refuse");
    let pending = prepare(Direction::Pull).await.unwrap();
    assert!(fixture.execute(&pending).await.is_err());
    assert_eq!(git(root, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(&fixture.remote, &["rev-parse", "HEAD"]), diverged);
}
