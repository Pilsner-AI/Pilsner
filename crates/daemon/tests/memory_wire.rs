//! Workspace memory over the real WebSocket session and SQLite store.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use pilsner_domain::{
    Workspace, id,
    memory::{MemoryRecord, MemoryScope},
};
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::{fs, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

struct Policy(String);

impl AccessPolicy for Policy {
    fn bind(&self, origin: Origin) -> Result<Origin> {
        Ok(if origin == Origin::Local {
            Origin::ManagedLocal
        } else {
            origin
        })
    }
    fn authorize(
        &self,
        origin: Origin,
        session: Option<&str>,
        action: &str,
        request: &Value,
    ) -> Result<()> {
        ensure!(
            origin != Origin::Organization
                || matches!(session, Some("fixture-viewer" | "fixture-admin")),
            "invalid test session"
        );
        ensure!(
            !action.starts_with("workspace.memory.")
                || matches!(
                    action,
                    "workspace.memory.access.request" | "workspace.memory.search.request"
                )
                || request["workspaceId"] != self.0,
            "fixture workspace grants read-only memory access"
        );
        Ok(())
    }
}

struct Wire(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Wire {
    async fn connect(url: &str, auth: Value) -> Result<Self> {
        let (ws, _) = connect_async(url).await?;
        let mut wire = Self(ws);
        wire.send(json!({
            "type":"hello","protocolVersion":1,"clientId":id("test"),"clientType":"browser","auth":auth
        })).await?;
        let status = wire.receive().await?;
        assert_eq!(status["payload"]["status"], "server_info", "{status}");
        Ok(wire)
    }

    async fn send(&mut self, frame: Value) -> Result<()> {
        self.0.send(Message::Text(frame.to_string().into())).await?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<Value> {
        timeout(Duration::from_secs(10), async {
            while let Some(frame) = self.0.next().await {
                let Message::Text(text) = frame? else {
                    continue;
                };
                let frame: Value = serde_json::from_str(&text)?;
                if frame["type"] == "session" {
                    return Ok(frame["message"].clone());
                }
            }
            anyhow::bail!("memory test socket closed")
        })
        .await
        .context("waiting for memory test socket")?
    }

    async fn call(&mut self, kind: &str, mut fields: Value) -> Result<Value> {
        let request_id = id("request");
        fields["type"] = json!(kind);
        fields["requestId"] = json!(request_id);
        self.send(json!({"type":"session","message":fields}))
            .await?;
        timeout(Duration::from_secs(10), async {
            loop {
                let response = self.receive().await?;
                if response["payload"]["requestId"] == request_id {
                    return Ok(response);
                }
            }
        })
        .await
        .context("waiting for correlated memory reply")?
    }
}

fn payload(frame: &Value, response_type: &str) -> Value {
    assert_eq!(frame["type"], response_type, "{frame}");
    frame["payload"].clone()
}

fn rejected(frame: &Value) {
    assert!(
        frame["payload"]["error"].is_string(),
        "expected rejection: {frame}"
    );
}

fn fixture_record(id: &str, workspace: &str, updated: &str) -> MemoryRecord {
    MemoryRecord {
        id: id.into(),
        scope: MemoryScope::Workspace,
        workspace_id: workspace.into(),
        scope_id: workspace.into(),
        title: format!("Fixture {id}"),
        body: "check token=testfixturetoken".into(),
        source_session_id: None,
        source_artifact_id: None,
        revision: 1,
        created_at: updated.into(),
        updated_at: updated.into(),
        promoted_at: None,
        citations: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retention_and_exports_enforce_scope_and_reviewed_revisions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let (workspace, other_workspace, denied_workspace, large_workspace) = {
        let mut db = Store::open(&home.join("data/pilsner.db"))?;
        let p = db.register(dir.path().to_str().unwrap(), "fixture", false)?;
        let mut workspaces = Vec::new();
        for id in ["wks-first", "wks-other", "wks-denied", "wks-size-limit"] {
            workspaces.push(
                db.create_workspace(
                    id,
                    Workspace {
                        id: id.into(),
                        project_id: p.id.clone(),
                        name: id.into(),
                        cwd: dir.path().display().to_string(),
                        kind: "local".into(),
                        archived: false,
                        background: false,
                    },
                )?
                .id,
            );
        }
        let [first, other, denied, large]: [String; 4] = workspaces.try_into().unwrap();
        for (id, workspace, updated) in [
            ("old-a", &first, "2020-01-01T00:00:00Z"),
            ("old-b", &first, "2020-01-02T00:00:00Z"),
            ("shared", &first, "2020-01-01T00:00:00Z"),
            ("boundary", &first, "2021-01-01T00:00:00Z"),
            ("other", &other, "2020-01-01T00:00:00Z"),
        ] {
            db.create_memory(&fixture_record(id, workspace, updated))?;
        }
        db.promote_memory(&db.memory("shared")?, "2020-01-02T00:00:00Z")?;
        for i in 0..35 {
            let mut record = fixture_record(&format!("large-{i}"), &large, "2020-01-01");
            record.body = "x".repeat(64 * 1024);
            db.create_memory(&record)?;
        }
        (first, other, denied, large)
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
    let key = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Wire::connect(&url, json!({"kind":"localCredential","token":key})).await?;

    for (subject, role) in [("fixture-viewer", "viewer"), ("fixture-admin", "admin")] {
        let invite = payload(
            &owner
                .call(
                    "workspace.collaboration.invite.create.request",
                    json!({"workspaceId":workspace,"role":role}),
                )
                .await?,
            "workspace.collaboration.invite.create.response",
        );
        let mut collaborator =
            Wire::connect(&url, json!({"kind":"organization","token":subject})).await?;
        payload(
            &collaborator
                .call(
                    "workspace.collaboration.invite.accept.request",
                    json!({
                        "invitation":invite["invitation"],"subjectId":subject,"subjectKind":"person"
                    }),
                )
                .await?,
            "workspace.collaboration.invite.accept.response",
        );
        let access = payload(
            &collaborator
                .call(
                    "workspace.memory.access.request",
                    json!({"workspaceId":workspace}),
                )
                .await?,
            "workspace.memory.access.response",
        );
        for capability in [
            "canCreateLocal",
            "canExportLocal",
            "canRetainLocal",
            "canPromote",
        ] {
            assert_eq!(access[capability], false, "{capability}");
        }
        assert_eq!(access["canSearch"], true);
        assert_eq!(access["canExportShared"], role == "admin");
        let results = payload(
            &collaborator
                .call(
                    "workspace.memory.search.request",
                    json!({
                        "workspaceId":workspace,"query":"Fixture"
                    }),
                )
                .await?,
            "workspace.memory.search.response",
        );
        assert_eq!(results["hits"].as_array().unwrap().len(), 1);
        assert_eq!(results["hits"][0]["record"]["id"], "shared");
        rejected(
            &collaborator
                .call(
                    "workspace.memory.export.request",
                    json!({"workspaceId":workspace,"scope":"local"}),
                )
                .await?,
        );
        rejected(
            &collaborator
                .call(
                    "workspace.memory.retention.preview.request",
                    json!({"workspaceId":workspace,"before":"2021-01-01"}),
                )
                .await?,
        );
        rejected(
            &collaborator
                .call(
                    "workspace.memory.delete.request",
                    json!({"memoryId":"old-a","expectedRevision":1}),
                )
                .await?,
        );
        let export = collaborator
            .call(
                "workspace.memory.export.request",
                json!({"workspaceId":workspace,"scope":"shared"}),
            )
            .await?;
        if role == "admin" {
            let exported = payload(&export, "workspace.memory.export.response");
            assert_eq!(exported["records"].as_array().unwrap().len(), 1);
            assert_eq!(exported["records"][0]["id"], "shared");
        } else {
            rejected(&export);
        }
        rejected(
            &collaborator
                .call(
                    "workspace.memory.search.request",
                    json!({"workspaceId":other_workspace,"query":"Fixture"}),
                )
                .await?,
        );
    }

    let managed = payload(
        &owner
            .call(
                "workspace.memory.access.request",
                json!({"workspaceId":denied_workspace}),
            )
            .await?,
        "workspace.memory.access.response",
    );
    assert_eq!(managed["canSearch"], true);
    for capability in [
        "canCreateLocal",
        "canExportLocal",
        "canExportShared",
        "canRetainLocal",
        "canPromote",
        "canCompact",
        "canDelete",
    ] {
        assert_eq!(managed[capability], false, "{capability}");
    }

    let before = "2021-01-01";
    for invalid in ["2021-02-30", "2021-1-1", "9999-01-01"] {
        rejected(
            &owner
                .call(
                    "workspace.memory.retention.preview.request",
                    json!({"workspaceId":workspace,"before":invalid}),
                )
                .await?,
        );
    }
    rejected(
        &owner
            .call(
                "workspace.memory.export.request",
                json!({"workspaceId":denied_workspace,"scope":"local"}),
            )
            .await?,
    );
    rejected(
        &owner
            .call(
                "workspace.memory.export.request",
                json!({"workspaceId":large_workspace,"scope":"local"}),
            )
            .await?,
    );
    let preview = payload(
        &owner
            .call(
                "workspace.memory.retention.preview.request",
                json!({"workspaceId":workspace,"before":before}),
            )
            .await?,
        "workspace.memory.retention.preview.response",
    );
    assert_eq!(preview["entries"].as_array().unwrap().len(), 2);
    assert_eq!(preview["entries"][0]["id"], "old-a");
    assert_eq!(preview["entries"][1]["id"], "old-b");
    let token = &preview["previewToken"];
    rejected(
        &owner
            .call(
                "workspace.memory.retention.apply.request",
                json!({"workspaceId":other_workspace,"previewToken":token}),
            )
            .await?,
    );
    rejected(
        &owner
            .call(
                "workspace.memory.retention.apply.request",
                json!({"workspaceId":workspace,"previewToken":"not-a-preview"}),
            )
            .await?,
    );

    payload(
        &owner
            .call(
                "workspace.memory.promote.request",
                json!({"memoryId":"old-b"}),
            )
            .await?,
        "workspace.memory.promote.response",
    );
    rejected(
        &owner
            .call(
                "workspace.memory.retention.apply.request",
                json!({"workspaceId":workspace,"previewToken":token}),
            )
            .await?,
    );
    let new_preview = payload(
        &owner
            .call(
                "workspace.memory.retention.preview.request",
                json!({"workspaceId":workspace,"before":before}),
            )
            .await?,
        "workspace.memory.retention.preview.response",
    );
    assert_eq!(new_preview["entries"].as_array().unwrap().len(), 1);
    let new_token = &new_preview["previewToken"];
    let result = payload(
        &owner
            .call(
                "workspace.memory.retention.apply.request",
                json!({"workspaceId":workspace,"previewToken":new_token}),
            )
            .await?,
        "workspace.memory.retention.apply.response",
    );
    assert_eq!(result["deleted"], 1);
    rejected(
        &owner
            .call(
                "workspace.memory.retention.apply.request",
                json!({"workspaceId":workspace,"previewToken":new_token}),
            )
            .await?,
    );

    for (scope, expected) in [
        ("local", vec!["boundary"]),
        ("shared", vec!["shared", "old-b"]),
    ] {
        let result = payload(
            &owner
                .call(
                    "workspace.memory.export.request",
                    json!({"workspaceId":workspace,"scope":scope}),
                )
                .await?,
            "workspace.memory.export.response",
        );
        let records = result["records"].as_array().unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| record["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected
        );
        assert!(
            records
                .iter()
                .all(|record| !record.to_string().contains("testfixturetoken"))
        );
    }
    let mut client = Client::connect(&url, Auth::Local(key)).await?;
    daemon.stop(&mut client).await
}
