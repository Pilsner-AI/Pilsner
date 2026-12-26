//! Checkout history and edits require current authority over the resolved checkouts.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};

const HISTORY: &str = "checkout.commits.list.request";
const FILE: &str = "checkout.commits.file_diff.request";
const LIST: &str = "stash_list_request";
const SAVE: &str = "stash_save_request";
const POP: &str = "stash_pop_request";
const POLICY_DETAIL: &str = "private policy explanation";
const SUBJECT: &str = "private committed subject";
const ORIGINAL: &str = "private committed text\n";
const STASHED: &str = "private stashed text\n";
const BRANCH: &str = "private-stash-label";
const UNTRACKED: &[u8] = b"\0fixture bytes\xff";

#[derive(Default)]
struct ScopePolicy {
    revoked: Mutex<Option<(Value, PathBuf)>>,
    refused: Mutex<Vec<String>>,
}

impl AccessPolicy for ScopePolicy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if matches!(method, HISTORY | FILE | LIST | SAVE | POP)
            && self
                .revoked
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|(id, cwd)| {
                    &input["workspaceId"] == id
                        && input["cwd"].as_str().map(Path::new) == Some(cwd.as_path())
                })
        {
            self.refused.lock().unwrap().push(method.into());
            anyhow::bail!(POLICY_DETAIL);
        }
        Ok(())
    }
}

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    ensure!(
        output.status.success(),
        "fixture Git command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().into())
}

fn init_repo(path: &Path, subject: &str) -> Result<String> {
    fs::create_dir(path)?;
    git(path, &["init", "-q", "-b", "main"])?;
    fs::write(path.join("tracked.txt"), ORIGINAL)?;
    git(path, &["add", "--", "tracked.txt"])?;
    git(
        path,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            subject,
        ],
    )?;
    git(path, &["config", "--local", "user.name", "Fixture"])?;
    git(
        path,
        &["config", "--local", "user.email", "fixture@example.invalid"],
    )?;
    git(path, &["rev-parse", "HEAD"])
}

async fn exchange(client: &mut Client, request: &Value) -> Result<Value> {
    let kind = request["type"].as_str().context("fixture method missing")?;
    let response = format!("{}response", kind.strip_suffix("request").unwrap());
    client.send_session(request.clone()).await?;
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            let payload = &message["payload"];
            if payload["requestId"] == request["requestId"] {
                assert_eq!(message["type"], response);
                assert_eq!(payload["cwd"], request["cwd"]);
                return Ok(payload.clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn checkout_authority_blocks_history_stash_and_success_receipt_replay() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let home = base.join("home");
    let cwd = base.join("restricted checkout");
    let other = base.join("allowed checkout");
    let head = init_repo(&cwd, SUBJECT)?;
    init_repo(&other, "Allowed fixture commit")?;
    init_home(&home)?;
    let policy = Arc::new(ScopePolicy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(
            home.clone(),
            Some("127.0.0.1:0".into()),
            None,
            policy.clone(),
        ),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = Client::connect(&url, Auth::Local(token)).await?;
    let selected = client
        .request("workspace.create", json!({"cwd":cwd}))
        .await?;
    let permitted = client
        .request("workspace.create", json!({"cwd":other}))
        .await?;
    assert!(selected["id"].is_string() && permitted["id"].is_string());
    assert_ne!(selected["id"], permitted["id"]);
    let request =
        |kind, id| json!({"type":kind,"cwd":cwd,"requestId":id,"workspaceId":permitted["id"]});
    let history = request(HISTORY, "history");
    let mut file = request(FILE, "file");
    file["sha"] = json!(head);
    file["path"] = json!("tracked.txt");
    let list = request(LIST, "list");
    let mut save = request(SAVE, "save");
    save["branch"] = json!(BRANCH);
    let mut pop = request(POP, "pop");
    pop["stashIndex"] = json!(0);

    let commits = exchange(&mut client, &history).await?;
    assert_eq!(commits["commits"][0]["subject"], SUBJECT);
    let diff = exchange(&mut client, &file).await?;
    assert_eq!(diff["file"]["path"], "tracked.txt");
    assert_eq!(
        diff["file"]["hunks"][0]["lines"],
        json!([
            {"type":"header","content":"@@ -0,0 +1 @@"},
            {"type":"add","content":ORIGINAL.trim_end()}
        ])
    );
    let tracked = cwd.join("tracked.txt");
    fs::write(&tracked, STASHED)?;
    assert_eq!(exchange(&mut client, &save).await?["success"], true);
    assert_eq!(
        exchange(&mut client, &list).await?["entries"][0]["branch"],
        BRANCH
    );
    let surviving_stash = git(&cwd, &["rev-parse", "refs/stash"])?;
    fs::write(&tracked, "restore this newer edit\n")?;
    save["requestId"] = json!("newer-save");
    assert_eq!(exchange(&mut client, &save).await?["success"], true);
    let receipt = exchange(&mut client, &pop).await?;
    assert_eq!(receipt["success"], true);
    assert_eq!(fs::read_to_string(&tracked)?, "restore this newer edit\n");
    assert_eq!(
        git(&cwd, &["stash", "list", "--format=%H"])?,
        surviving_stash
    );

    fs::write(&tracked, ORIGINAL)?;
    let untracked = cwd.join("untracked.bin");
    fs::write(&untracked, UNTRACKED)?;
    *policy.revoked.lock().unwrap() = Some((selected["id"].clone(), cwd.clone()));
    save["requestId"] = json!("denied-save");
    let mut fresh_pop = pop.clone();
    fresh_pop["requestId"] = json!("denied-pop");
    for frame in [&history, &file, &list, &save, &fresh_pop, &pop] {
        let reply = exchange(&mut client, frame).await?;
        let code = match frame["type"].as_str().unwrap() {
            HISTORY => {
                assert_eq!(reply["commits"], json!([]));
                assert!(reply["baseRef"].is_null());
                "UNKNOWN"
            }
            FILE => {
                assert!(reply["file"].is_null());
                "UNKNOWN"
            }
            LIST => {
                assert_eq!(reply["entries"], json!([]));
                "NOT_ALLOWED"
            }
            _ => {
                assert_eq!(reply["success"], false);
                "NOT_ALLOWED"
            }
        };
        assert_eq!(reply["error"]["code"], code);
        let content = reply.to_string();
        for private in [
            POLICY_DETAIL,
            SUBJECT,
            ORIGINAL.trim_end(),
            STASHED.trim_end(),
            BRANCH,
        ] {
            assert!(
                !content.contains(private),
                "private data in checkout refusal"
            );
        }
        assert_eq!(fs::read_to_string(&tracked)?, ORIGINAL);
        assert_eq!(fs::read(&untracked)?, UNTRACKED);
        assert_eq!(
            git(&cwd, &["stash", "list", "--format=%H"])?,
            surviving_stash
        );
        assert_eq!(git(&cwd, &["rev-parse", "HEAD"])?, head);
    }
    assert_eq!(
        *policy.refused.lock().unwrap(),
        [HISTORY, FILE, LIST, SAVE, POP, POP]
    );
    let allowed =
        json!({"type":HISTORY,"cwd":other,"requestId":"allowed","workspaceId":selected["id"]});
    let reply = exchange(&mut client, &allowed).await?;
    assert_eq!(reply["commits"][0]["subject"], "Allowed fixture commit");

    *policy.revoked.lock().unwrap() = None;
    assert_eq!(exchange(&mut client, &pop).await?, receipt);
    assert_eq!(
        git(&cwd, &["stash", "list", "--format=%H"])?,
        surviving_stash
    );
    assert_eq!(fs::read_to_string(&tracked)?, ORIGINAL);
    assert_eq!(fs::read(&untracked)?, UNTRACKED);
    daemon.stop(&mut client).await
}

const MERGE: &str = "checkout_merge_request";

#[derive(Default)]
struct MergeRules {
    scopes: Vec<(Value, PathBuf)>,
    revoked: Option<usize>,
    seen: Vec<usize>,
}

#[derive(Default)]
struct MergePolicy(Mutex<MergeRules>);

impl MergePolicy {
    fn revoke(&self, scope: Option<usize>) {
        let mut rules = self.0.lock().unwrap();
        rules.revoked = scope;
        rules.seen.clear();
    }

    fn assert_checked(&self, scope: usize) {
        assert!(
            self.0.lock().unwrap().seen.contains(&scope),
            "merge policy did not see the resolved scope {scope}"
        );
    }
}

impl AccessPolicy for MergePolicy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if method == MERGE {
            let mut rules = self.0.lock().unwrap();
            let scope = rules
                .scopes
                .iter()
                .position(|(id, cwd)| {
                    id == &input["workspaceId"]
                        && input["cwd"].as_str().map(Path::new) == Some(cwd.as_path())
                })
                .context(POLICY_DETAIL)?;
            rules.seen.push(scope);
            ensure!(rules.revoked != Some(scope), "{POLICY_DETAIL}");
        }
        Ok(())
    }
}

fn commit_file(cwd: &Path, file: &str) -> Result<String> {
    fs::write(cwd.join(file), file)?;
    git(cwd, &["add", "--", file])?;
    git(cwd, &["-c", "commit.gpgsign=false", "commit", "-qm", file])?;
    git(cwd, &["rev-parse", "HEAD"])
}

fn assert_merge_denied(reply: &Value) {
    assert_eq!(reply["success"], false, "{reply}");
    assert!(
        matches!(
            reply["error"]["code"].as_str(),
            Some("NOT_ALLOWED" | "UNKNOWN")
        ),
        "{reply}"
    );
    assert!(reply["error"]["message"].is_string(), "{reply}");
    assert!(!reply.to_string().contains(POLICY_DETAIL), "{reply}");
}

#[tokio::test]
async fn merge_to_base_requires_both_current_checkout_grants_even_for_replay() -> Result<()> {
    const SOURCE: usize = 0;
    const TARGET: usize = 1;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let home = root.join("home");
    let base = root.join("base checkout");
    let topic = root.join("topic checkout");
    let outside = root.join("unregistered checkout");
    let start = init_repo(&base, "Fixture starting point")?;
    for (branch, path) in [("topic", &topic), ("private-base", &outside)] {
        git(
            &base,
            &[
                "worktree",
                "add",
                "-qb",
                branch,
                path.to_str().context("fixture path")?,
            ],
        )?;
    }
    let first_source = commit_file(&topic, "source.txt")?;
    init_home(&home)?;
    let providers: serde_json::Map<_, _> = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect();
    fs::write(
        home.join("config.json"),
        json!({"listen":"127.0.0.1:0","providers":providers}).to_string(),
    )?;
    let policy = Arc::new(MergePolicy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = Client::connect(&url, Auth::Local(token)).await?;
    for cwd in [&topic, &base] {
        let row = client
            .request("workspace.create", json!({"cwd":cwd}))
            .await?;
        assert!(row["id"].is_string(), "{row}");
        policy
            .0
            .lock()
            .unwrap()
            .scopes
            .push((row["id"].clone(), cwd.clone()));
    }

    let frame = |id, branch| {
        json!({"type":MERGE,"requestId":id,"cwd":topic,"baseRef":branch,
            "strategy":"merge","requireCleanTarget":true})
    };
    assert_merge_denied(&exchange(&mut client, &frame("outside", "private-base")).await?);
    assert_eq!(git(&outside, &["rev-parse", "HEAD"])?, start);
    assert!(!outside.join("source.txt").exists());

    for (id, revoked) in [("target-denied", TARGET), ("source-denied", SOURCE)] {
        policy.revoke(Some(revoked));
        assert_merge_denied(&exchange(&mut client, &frame(id, "main")).await?);
        policy.assert_checked(revoked);
        assert_eq!(git(&base, &["rev-parse", "HEAD"])?, start);
        assert_eq!(git(&topic, &["rev-parse", "HEAD"])?, first_source);
        assert!(!base.join("source.txt").exists());
    }

    policy.revoke(None);
    let original = frame("successful", "main");
    let receipt = exchange(&mut client, &original).await?;
    assert_eq!(receipt["success"], true, "{receipt}");
    policy.assert_checked(SOURCE);
    policy.assert_checked(TARGET);
    assert_eq!(fs::read_to_string(base.join("source.txt"))?, "source.txt");
    let merged = git(&base, &["rev-parse", "HEAD"])?;
    let newer = commit_file(&topic, "newer.txt")?;

    for revoked in [TARGET, SOURCE] {
        policy.revoke(Some(revoked));
        assert_merge_denied(&exchange(&mut client, &original).await?);
        policy.assert_checked(revoked);
        assert_eq!(git(&base, &["rev-parse", "HEAD"])?, merged);
        assert_eq!(git(&topic, &["rev-parse", "HEAD"])?, newer);
        assert!(!base.join("newer.txt").exists());
    }

    policy.revoke(None);
    assert_eq!(exchange(&mut client, &original).await?, receipt);
    policy.assert_checked(SOURCE);
    policy.assert_checked(TARGET);
    assert_eq!(git(&base, &["rev-parse", "HEAD"])?, merged);
    assert!(!base.join("newer.txt").exists());
    daemon.stop(&mut client).await
}
