//! Exercise the GitHub picker across the daemon WebSocket with an isolated tool.
#![cfg(unix)]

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
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration};
use tokio::time::timeout;

const SEARCH: &str = "workspace.github.search_repositories.request";
const REPLY: &str = "workspace.github.search_repositories.response";
const FEATURE: &str = "workspaceGithubRepositorySearch";
const PRIVATE: &str = "private picker fixture detail";
const UPDATED: &str = "2026-07-15T10:00:00Z";

const GH: &str = r#"#!/usr/bin/python3
import json, pathlib, sys

args = sys.argv[1:]
fixture = pathlib.Path(sys.argv[0]).parent
with (fixture / 'gh-calls').open('a') as out:
    out.write(json.dumps(args) + '\n')

if (fixture / 'signed-out').exists():
    print('To get started with GitHub CLI, please run: gh auth login (private picker fixture detail)', file=sys.stderr)
    sys.exit(4)
if args[:3] == ['config', 'get', 'git_protocol']:
    print('ssh')
elif args[:2] == ['auth', 'status']:
    pass
elif args[:2] == ['repo', 'list']:
    print(json.dumps([dict(
        id='R_listed', name='internal', nameWithOwner='fixture-org/internal',
        description=None, visibility='PRIVATE', isPrivate=True,
        updatedAt='2026-07-15T10:00:00Z', url='https://github.com/fixture-org/internal',
        sshUrl='git@github.com:fixture-org/internal.git',
    )]))
elif args[:2] == ['search', 'repos']:
    if 'broken' in args:
        print('private picker fixture detail', file=sys.stderr)
        sys.exit(1)
    assert 'matching fixture' in args, args
    print(json.dumps([dict(
        id='R_found', name='matching', fullName='other-owner/matching',
        description='A fixture result', visibility='public', isPrivate=False,
        updatedAt='2026-07-15T10:00:00Z', url='https://github.com/other-owner/matching',
    )]))
else:
    raise AssertionError(args)
"#;

struct Policy(Option<&'static str>);

impl AccessPolicy for Policy {
    fn authorize(&self, origin: Origin, _: Option<&str>, action: &str, _: &Value) -> Result<()> {
        ensure!(origin == Origin::Local, "fixture requires the local owner");
        ensure!(Some(action) != self.0, "{PRIVATE}");
        Ok(())
    }
}

async fn start(
    root: &Path,
    network: bool,
    configured: bool,
    deny: Option<&'static str>,
) -> Result<(DaemonFixture, Client)> {
    let home = root.join("host");
    init_home(&home)?;
    let mut forge = json!({"allowNetwork":network});
    if configured {
        let gh = root.join("gh");
        fs::write(&gh, GH)?;
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700))?;
        forge["gh"] = json!(gh);
    }
    fs::write(
        home.join("config.json"),
        json!({"listen":"127.0.0.1:0","forge":forge}).to_string(),
    )?;
    let host = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, Arc::new(Policy(deny))),
    )
    .await?;
    let client = Client::connect(
        &format!("ws://{}/ws", host.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    Ok((host, client))
}

async fn search(client: &mut Client, id: &str, query: &str, limit: Option<u64>) -> Result<Value> {
    let mut request = json!({"type":SEARCH,"requestId":id,"query":query});
    if let Some(limit) = limit {
        request["limit"] = json!(limit);
    }
    client.send_session(request).await?;
    timeout(Duration::from_secs(15), async {
        loop {
            let frame = client.recv().await?;
            if frame["type"] == "session" && frame["message"]["payload"]["requestId"] == id {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await
    .context("wait for correlated repository search response")?
}

fn capabilities(client: &Client, expected: bool) {
    let feature = &client.info["features"][FEATURE];
    if expected {
        assert_eq!(feature, true);
    } else {
        assert!(feature.is_null() || feature == false, "{}", client.info);
    }
}

fn success(reply: Value, id: &str, repository: Value) {
    assert_eq!(
        reply,
        json!({"type":REPLY,"payload":{
            "requestId":id,"status":"success","available":true,"error":null,
            "repositories":[repository]
        }})
    );
}

fn status(reply: &Value, expected: &str, available: bool) {
    assert_eq!(reply["type"], REPLY, "{reply}");
    assert_eq!(reply["payload"]["status"], expected, "{reply}");
    assert_eq!(reply["payload"]["available"], available);
    assert_eq!(reply["payload"]["repositories"], json!([]));
    assert!(
        reply["payload"]["error"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );
    assert!(!reply.to_string().contains(PRIVATE));
}

fn calls(root: &Path) -> Result<Vec<Vec<String>>> {
    match fs::read_to_string(root.join("gh-calls")) {
        Ok(log) => log
            .lines()
            .map(|line| serde_json::from_str(line).context("fixture command arguments"))
            .collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

#[tokio::test]
async fn github_picker_lists_and_searches_with_ssh_clone_urls() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let (host, mut client) = start(&root, true, true, None).await?;
    capabilities(&client, true);
    success(
        search(&mut client, "listed", "", None).await?,
        "listed",
        json!({
            "id":"R_listed","name":"internal","nameWithOwner":"fixture-org/internal",
            "description":null,"visibility":"private","updatedAt":UPDATED,
            "cloneUrl":"git@github.com:fixture-org/internal.git"
        }),
    );
    success(
        search(&mut client, "found", "matching fixture", Some(50)).await?,
        "found",
        json!({
            "id":"R_found","name":"matching","nameWithOwner":"other-owner/matching",
            "description":"A fixture result","visibility":"public","updatedAt":UPDATED,
            "cloneUrl":"git@github.com:other-owner/matching.git"
        }),
    );

    let invoked = calls(&root)?;
    for limit in [0, 51] {
        let id = format!("invalid-limit-{limit}");
        let reply = search(&mut client, &id, "matching fixture", Some(limit)).await?;
        assert_eq!(reply["type"], "rpc_error", "{reply}");
        assert_eq!(reply["payload"]["requestType"], SEARCH);
        assert_eq!(reply["payload"]["code"], "invalid_request");
    }
    assert_eq!(calls(&root)?, invoked);
    let prefix = |args: &[String], expected: &[&str]| {
        args.iter()
            .map(String::as_str)
            .take(expected.len())
            .eq(expected.iter().copied())
    };
    assert!(invoked.iter().any(|args| prefix(args, &["repo", "list"])));
    assert!(invoked.iter().any(|args| {
        prefix(args, &["search", "repos"])
            && args.iter().any(|arg| arg == "matching fixture")
            && args.windows(2).any(|pair| pair == ["--limit", "50"])
    }));
    assert!(
        invoked
            .iter()
            .any(|args| prefix(args, &["config", "get", "git_protocol"]))
    );

    status(
        &search(&mut client, "tool-error", "broken", Some(1)).await?,
        "error",
        true,
    );
    fs::write(root.join("signed-out"), "")?;
    status(
        &search(&mut client, "signed-out", "", None).await?,
        "unauthenticated",
        false,
    );
    host.stop(&mut client).await
}

#[tokio::test]
async fn github_picker_denies_both_wire_and_forge_access_before_running_gh() -> Result<()> {
    for deny in [SEARCH, "forge.inspect"] {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let (host, mut client) = start(&root, true, true, Some(deny)).await?;
        capabilities(&client, false);
        let reply = search(&mut client, "denied", "matching fixture", Some(1)).await?;
        assert_eq!(reply["type"], "rpc_error", "{reply}");
        assert_eq!(reply["payload"]["requestType"], SEARCH);
        assert_eq!(reply["payload"]["code"], "access_denied");
        assert!(!reply.to_string().contains(PRIVATE));
        assert!(calls(&root)?.is_empty());
        host.stop(&mut client).await?;
    }
    Ok(())
}

#[tokio::test]
async fn github_picker_is_unavailable_without_explicit_network_and_gh() -> Result<()> {
    for (network, configured) in [(true, false), (false, true)] {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let (host, mut client) = start(&root, network, configured, None).await?;
        capabilities(&client, false);
        let first = search(&mut client, "unavailable-list", "", None).await?;
        let next = search(&mut client, "unavailable-search", PRIVATE, Some(1)).await?;
        for reply in [&first, &next] {
            status(reply, "unavailable", false);
            assert_eq!(reply["payload"]["reason"], "gh_missing");
            assert!(
                !reply
                    .to_string()
                    .contains(root.to_str().context("fixture root")?)
            );
        }
        assert_eq!(first["payload"]["error"], next["payload"]["error"]);
        assert!(calls(&root)?.is_empty());
        host.stop(&mut client).await?;
    }
    Ok(())
}
