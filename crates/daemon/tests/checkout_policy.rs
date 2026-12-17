//! Checkout history and stash receipts require current authority over the resolved checkout.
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
        diff["file"]["hunks"][0]["lines"][0]["content"],
        ORIGINAL.trim_end()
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
