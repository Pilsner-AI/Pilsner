//! Manage genuine paired identities through the local-owner WebSocket.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use pilsner_domain::{Workspace, id};
use pilsner_host_links::{Owner, Registry, RelayEndpoint, Scope};
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::{fs, sync::Arc, time::Duration};

const LIST: &str = "workspace.collaboration.paired_devices.list.request";
const CHANGE: &str = "workspace.collaboration.paired_devices.change.request";
const PASSWORD: &str = "synthetic-paired-membership-password";

struct Policy(String);
impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, action: &str, input: &Value) -> Result<()> {
        if action == CHANGE && input["workspaceId"] == self.0 {
            ensure!(
                input["cwd"].is_string(),
                "workspace must be resolved before policy"
            );
            anyhow::bail!("fixture policy denied changing this workspace");
        }
        Ok(())
    }
}

async fn call(client: &mut Client, kind: &str, mut fields: Value) -> Result<Value> {
    let request = id("request");
    fields["type"] = json!(kind);
    fields["requestId"] = json!(request);
    client.send_session(fields).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response = client.recv().await?;
            if response["message"]["payload"]["requestId"] == request {
                return Ok(response["message"].clone());
            }
        }
    })
    .await?
}

fn payload(frame: &Value, request: &str) -> Value {
    assert_eq!(
        frame["type"],
        request.replace(".request", ".response"),
        "{frame}"
    );
    frame["payload"].clone()
}

fn refused(frame: &Value, message: &str) {
    assert_eq!(frame["type"], "rpc_error", "{frame}");
    assert!(
        frame["payload"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains(message),
        "{frame}"
    );
    assert!(frame["payload"].get("devices").is_none(), "{frame}");
}

fn review(list: &Value, device: &Value, role: Value) -> Value {
    json!({
        "workspaceId": list["workspaceId"],
        "selection": {
            "deviceId": device["id"], "deviceName": device["name"], "grantedAt": device["grantedAt"],
            "workspaceName": list["workspaceName"], "workspaceDirectory": list["workspaceDirectory"],
            "expectedMembershipId": device["membership"]["id"], "expectedRole":device["membership"]["role"],
            "expectedRevision": device["membership"]["revision"], "active": device["active"], "role": role,
        },
    })
}

async fn list(client: &mut Client, workspace: &str) -> Result<Value> {
    Ok(payload(
        &call(client, LIST, json!({"workspaceId":workspace})).await?,
        LIST,
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_grants_and_removes_access_only_for_a_reviewed_interact_pairing() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    init_home(&home)?;
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let relay_url = format!("ws://{}", relay.local_addr()?);
    let relay_task = tokio::spawn(async move { axum::serve(relay, pilsner_relay::relay()).await });
    let password = fixture.path().join("password");
    fs::write(&password, PASSWORD)?;
    fs::write(
        home.join("config.json"),
        json!({
            "listen":"127.0.0.1:0","relayUrl":relay_url,"passwordFile":password,
            "providers":{"codex":{"probe":false}}
        })
        .to_string(),
    )?;
    let path = fixture.path().display().to_string();
    let db_path = home.join("data/pilsner.db");
    let [workspace, denied_workspace] = {
        let mut db = Store::open(&db_path)?;
        let project = db.register(&path, "Paired membership fixture", false)?;
        let mut create = |workspace: &str| -> Result<String> {
            Ok(db
                .create_workspace(
                    workspace,
                    Workspace {
                        id: workspace.into(),
                        name: "Reviewed workspace".into(),
                        project_id: project.id.clone(),
                        cwd: path.clone(),
                        kind: "local".into(),
                        archived: false,
                        background: false,
                    },
                )?
                .id)
        };
        [create("fixture-workspace")?, create("denied-workspace")?]
    };
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(
            home.clone(),
            None,
            None,
            Arc::new(Policy(denied_workspace.clone())),
        ),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut owner = Client::connect(
        &url,
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    assert_eq!(owner.info["features"]["pairedWorkspaceMembership"], true);
    let issuer = Owner::open(
        &home.join("identities/links"),
        owner.info["serverId"].as_str().context("missing server")?,
    )?;
    let endpoint = RelayEndpoint::parse(&relay_url)?;
    let interact = Registry::open(&fixture.path().join("interact"))?
        .pair(
            &issuer.invite(&endpoint, Scope::Interact, Duration::from_secs(60))?,
            "Test Tablet",
        )
        .await?;
    let observe = Registry::open(&fixture.path().join("observe"))?
        .pair(
            &issuer.invite(&endpoint, Scope::Observe, Duration::from_secs(60))?,
            "Test Viewer",
        )
        .await?;

    let snapshot = list(&mut owner, &workspace).await?;
    assert_eq!(snapshot["workspaceName"], "Reviewed workspace");
    assert_eq!(snapshot["workspaceDirectory"], path);
    let devices = snapshot["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1, "{snapshot}");
    let candidate = &devices[0];
    assert_eq!(candidate["id"], interact.device_id);
    assert_eq!(candidate["name"], "Test Tablet");
    assert_eq!(candidate["active"], false);
    let grant = review(&snapshot, candidate, json!("admin"));

    let mut remote = Client::connect(&url, Auth::Password(PASSWORD.into())).await?;
    assert_ne!(remote.info["features"]["pairedWorkspaceMembership"], true);
    refused(
        &call(&mut remote, LIST, json!({"workspaceId":workspace})).await?,
        "unavailable",
    );
    refused(
        &call(&mut remote, CHANGE, grant.clone()).await?,
        "unavailable",
    );

    let mut wrong = grant.clone();
    wrong["selection"]["deviceId"] = json!(observe.device_id);
    refused(&call(&mut owner, CHANGE, wrong).await?, "no longer has");
    let mut wrong = grant.clone();
    wrong["selection"]["deviceName"] = json!("Unreviewed device");
    refused(&call(&mut owner, CHANGE, wrong).await?, "no longer has");
    let mut wrong = grant.clone();
    wrong["selection"]["workspaceDirectory"] = json!("/unreviewed");
    refused(&call(&mut owner, CHANGE, wrong).await?, "workspace changed");
    let mut denied = grant.clone();
    denied["workspaceId"] = json!(denied_workspace);
    refused(
        &call(&mut owner, CHANGE, denied).await?,
        "fixture policy denied",
    );

    let admin = payload(&call(&mut owner, CHANGE, grant.clone()).await?, CHANGE);
    assert_eq!(admin["membership"]["role"], "admin");
    assert_eq!(admin["membership"]["subjectKind"], "device");
    assert_eq!(admin["membership"]["subjectId"], interact.device_id);
    assert_eq!(admin["membership"]["workspaceId"], workspace);
    refused(
        &call(&mut owner, CHANGE, grant).await?,
        "membership changed",
    );
    let snapshot = list(&mut owner, &workspace).await?;
    let candidate = &snapshot["devices"][0];
    assert_eq!(candidate["active"], true);
    let stale_revoke = review(&snapshot, candidate, Value::Null);
    let downgrade = review(&snapshot, candidate, json!("editor"));
    for (field, wrong) in [
        ("expectedMembershipId", "member_replaced"),
        ("expectedRole", "editor"),
    ] {
        let mut stale = downgrade.clone();
        stale["selection"][field] = json!(wrong);
        refused(
            &call(&mut owner, CHANGE, stale).await?,
            "membership changed",
        );
    }
    let editor = payload(&call(&mut owner, CHANGE, downgrade).await?, CHANGE);
    assert_eq!(editor["membership"]["role"], "editor");
    refused(
        &call(&mut owner, CHANGE, stale_revoke).await?,
        "membership changed",
    );

    let snapshot = list(&mut owner, &workspace).await?;
    let request = review(&snapshot, &snapshot["devices"][0], Value::Null);
    let revoke = payload(&call(&mut owner, CHANGE, request.clone()).await?, CHANGE);
    assert_eq!(revoke["membership"]["revoked"], true);
    refused(
        &call(&mut owner, CHANGE, request).await?,
        "membership changed",
    );
    let snapshot = list(&mut owner, &workspace).await?;
    let fresh_grant = review(&snapshot, &snapshot["devices"][0], json!("editor"));
    let editor = payload(&call(&mut owner, CHANGE, fresh_grant).await?, CHANGE);
    let mut db = Store::open(&db_path)?;
    let mut expired = db
        .collaboration_membership(&workspace, &interact.device_id)?
        .unwrap();
    expired.expires_at = Some("2000-01-01T00:00:00Z".into());
    let snapshot = list(&mut owner, &workspace).await?;
    let request = review(&snapshot, &snapshot["devices"][0], json!("admin"));
    db.upsert_collaboration_membership(&expired, "fixture-expired")?;
    refused(
        &call(&mut owner, CHANGE, request).await?,
        "membership changed",
    );
    let snapshot = list(&mut owner, &workspace).await?;
    assert_eq!(snapshot["devices"][0]["active"], false);
    let request = review(&snapshot, &snapshot["devices"][0], json!("admin"));
    assert!(issuer.revoke(&interact.device_id)?);
    refused(
        &call(&mut owner, CHANGE, request.clone()).await?,
        "no longer has",
    );
    assert_eq!(list(&mut owner, &workspace).await?["devices"], json!([]));
    assert_eq!(
        db.collaboration_membership(&workspace, &interact.device_id)?
            .unwrap()
            .revision,
        editor["membership"]["revision"].as_i64().unwrap()
    );
    let audit = db.collaboration_audit(&workspace)?;
    assert_eq!(
        audit
            .iter()
            .filter(|entry| entry.actor_id == "local-owner")
            .count(),
        4
    );
    assert!(db.collaboration_memberships(&denied_workspace)?.is_empty());
    drop(db);
    #[cfg(unix)]
    {
        let disabled = call(
            &mut owner,
            "set_daemon_config_request",
            json!({"config":{"relay":{"enabled":false}}}),
        )
        .await?;
        assert_eq!(disabled["type"], "set_daemon_config_response", "{disabled}");
        assert!(disabled["payload"]["error"].is_null(), "{disabled}");
        refused(
            &call(&mut owner, LIST, json!({"workspaceId":workspace})).await?,
            "pairing is disabled",
        );
        refused(
            &call(&mut owner, CHANGE, request).await?,
            "pairing is disabled",
        );
    }
    daemon.stop(&mut owner).await?;
    relay_task.abort();
    Ok(())
}
