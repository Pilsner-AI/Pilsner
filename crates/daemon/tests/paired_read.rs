#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use pilsner_host_links::{LinkClient, Operation, Registry, Scope};
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};

const PRIVATE: &str = "fixture-private-provider-payload";
const READ_ERROR: &str = "fixture-private-policy-error";

#[derive(Default)]
struct Policy(Mutex<Rules>);

#[derive(Default)]
struct Rules {
    device: String,
    workspace: String,
    deny: Option<(String, usize)>,
    checked: Vec<(String, Value)>,
}

impl AccessPolicy for Policy {
    fn authorize(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        if origin != Origin::Device {
            return Ok(());
        }
        let mut rules = self.0.lock().unwrap();
        ensure!(session == Some(rules.device.as_str()), "{READ_ERROR}");
        rules.checked.push((method.to_owned(), input.clone()));
        let count = rules
            .checked
            .iter()
            .filter(|(checked, _)| checked == method)
            .count();
        ensure!(
            !rules
                .deny
                .as_ref()
                .is_some_and(|(deny, nth)| deny == method && count >= *nth),
            "{READ_ERROR}"
        );
        if let Some(workspace) = input["workspaceId"].as_str() {
            ensure!(workspace == rules.workspace, "{READ_ERROR}");
        }
        Ok(())
    }
}

async fn paired_read(link: &mut LinkClient, mut query: Value, expected: &str) -> Result<Value> {
    query["requestId"] = json!("paired-read-fixture");
    let response = link.request(Operation::directory_read(query)?).await?;
    assert_eq!(response["type"], "session", "{response}");
    assert_eq!(response["message"]["type"], expected, "{response}");
    assert_eq!(
        response["message"]["payload"]["requestId"],
        "paired-read-fixture"
    );
    let raw = response.to_string();
    assert!(!raw.contains(PRIVATE) && !raw.contains(READ_ERROR));
    Ok(response["message"]["payload"].clone())
}

#[tokio::test]
async fn paired_destination_checks_live_scope_and_returns_only_public_active_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("host");
    init_home(&home)?;
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let relay_url = format!("ws://{}", relay.local_addr()?);
    let (stop_relay, relay_stop) = tokio::sync::oneshot::channel::<()>();
    let relay_task = tokio::spawn(async move {
        axum::serve(relay, pilsner_relay::relay())
            .with_graceful_shutdown(async {
                let _ = relay_stop.await;
            })
            .await
    });
    fs::write(
        home.join("config.json"),
        json!({"listen":"127.0.0.1:0","relayUrl":relay_url,
        "providers":{"codex":{"probe":false}}})
        .to_string(),
    )?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let mut owner = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let workspace = |name: &str| {
        let path = dir.path().join(name);
        fs::create_dir_all(&path).unwrap();
        json!({"cwd":path})
    };
    let active = owner
        .request("workspace.create", workspace("active"))
        .await?;
    let outside = owner
        .request("workspace.create", workspace("outside"))
        .await?;
    let ws = active["id"].as_str().unwrap();
    let ws_outside = outside["id"].as_str().unwrap();
    let agent = owner
        .request(
            "agent.create",
            json!({"workspaceId":ws,"provider":"codex",
        "title":"Public fixture agent","metadata":{"private":PRIVATE}}),
        )
        .await?;
    let blocked = owner
        .request(
            "agent.create",
            json!({"workspaceId":ws_outside,"provider":"codex"}),
        )
        .await?;
    let archived = owner
        .request("agent.create", json!({"workspaceId":ws,"provider":"codex"}))
        .await?;
    let id = agent["id"].as_str().unwrap();
    let outside_id = blocked["id"].as_str().unwrap();
    let archived_id = archived["id"].as_str().unwrap();
    let archived_ws = owner
        .request("workspace.create", workspace("archived"))
        .await?;
    let archived_ws_id = archived_ws["id"].as_str().unwrap();
    let archived_workspace_agent = owner
        .request(
            "agent.create",
            json!({"workspaceId":archived_ws_id,"provider":"codex"}),
        )
        .await?;
    let archived_workspace_agent = archived_workspace_agent["id"].as_str().unwrap();

    let mut db = Store::open(&home.join("data/pilsner.db"))?;
    db.update_workspace_for_automation(ws, &json!({"metadata":{"private":PRIVATE}}))?;
    let question_seq = db
        .record(
            id,
            "user_message",
            json!({"text":"Visible question","images":[{"data":PRIVATE}]}),
        )?
        .seq;
    let hidden_seq = db
        .record(
            id,
            "native",
            json!({"kind":"fixture-private","payload":PRIVATE}),
        )?
        .seq;
    let answer_seq = db
        .record(id, "assistant_message", json!({"text":"Visible answer"}))?
        .seq;
    let end_seq = db.record(id, "failed", json!({"message":PRIVATE}))?.seq;
    db.archive_agent(archived_id, true)?;
    db.archive_workspace(archived_ws_id, true)?;
    drop(db);

    owner
        .send_session(json!({"type":"daemon.get_pairing_offer.request","requestId":"pair"}))
        .await?;
    let pairing = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let frame = owner.recv().await?;
            if frame["message"]["payload"]["requestId"] == "pair" {
                break Ok::<_, anyhow::Error>(frame);
            }
        }
    })
    .await??;
    let invitation = pairing["message"]["payload"]["url"].as_str().unwrap();
    assert!(!invitation.is_empty(), "{pairing}");
    let registry = Registry::open(&dir.path().join("registry"))?;
    let registration = registry.pair(invitation, "Observe fixture").await?;
    assert_eq!(registration.scope, Scope::Observe);
    {
        let mut rules = policy.0.lock().unwrap();
        rules.device = registration.device_id;
        rules.workspace = ws.into();
    }
    let mut link = registry.connect(&registration.id).await?;
    let agents = paired_read(
        &mut link,
        json!({"type":"fetch_agents_request","filter":{"workspaceId":ws},"page":{"limit":10}}),
        "fetch_agents_response",
    )
    .await?;
    assert_eq!(agents["entries"].as_array().unwrap().len(), 1);
    assert_eq!(agents["entries"][0]["agent"]["id"], id);
    let detail = paired_read(
        &mut link,
        json!({"type":"fetch_agent_request","agentId":id}),
        "fetch_agent_response",
    )
    .await?;
    assert_eq!(detail["agent"]["id"], id);
    assert_eq!(detail["agent"]["workspaceId"], ws);
    assert_eq!(detail["agent"]["pendingPermissions"], json!([]));
    assert!(detail["agent"].get("metadata").is_none());
    let workspaces = paired_read(
        &mut link,
        json!({"type":"fetch_workspaces_request","filter":{"projectId":active["projectId"]}}),
        "fetch_workspaces_response",
    )
    .await?;
    assert_eq!(workspaces["entries"].as_array().unwrap().len(), 1);
    assert_eq!(workspaces["entries"][0]["id"], ws);
    let workspace_detail = paired_read(
        &mut link,
        json!({"type":"fetch_workspace_request","workspaceId":ws}),
        "fetch_workspace_response",
    )
    .await?;
    assert_eq!(workspace_detail["workspace"]["id"], ws);
    assert!(workspace_detail["workspace"].get("metadata").is_none());

    let timeline = paired_read(
        &mut link,
        json!({"type":"fetch_agent_timeline_request","agentId":id,"limit":9}),
        "fetch_agent_timeline_response",
    )
    .await?;
    assert_eq!(timeline["agentId"], id);
    assert_eq!(timeline["projection"], "projected");
    assert!(timeline.to_string().contains("Visible question"));
    assert!(timeline.to_string().contains("Visible answer"));
    assert!(timeline.to_string().contains("Agent operation failed"));
    let epoch = timeline["epoch"].as_str().unwrap();
    let cursor = |seq| json!({"epoch":epoch,"seq":seq});
    let page = |direction, position: Value| {
        json!({
            "type":"fetch_agent_timeline_request","agentId":id,
            "direction":direction,"cursor":position,"limit":1,
        })
    };
    assert_eq!(timeline["startCursor"], cursor(question_seq));
    assert_eq!(timeline["endCursor"], cursor(end_seq));

    let older = paired_read(
        &mut link,
        page("before", cursor(end_seq)),
        "fetch_agent_timeline_response",
    )
    .await?;
    assert_eq!(older["startCursor"], cursor(answer_seq));
    assert_eq!(older["endCursor"], cursor(answer_seq));
    assert!(older.to_string().contains("Visible answer"));
    assert!(!older.to_string().contains("Agent operation failed"));
    assert_eq!(older["hasOlder"], true);
    assert_eq!(older["hasNewer"], true);

    let filtered = paired_read(
        &mut link,
        page("before", cursor(answer_seq)),
        "fetch_agent_timeline_response",
    )
    .await?;
    assert_eq!(filtered["entries"], json!([]));
    assert_eq!(filtered["startCursor"], cursor(hidden_seq));
    assert_eq!(filtered["endCursor"], cursor(hidden_seq));
    assert_eq!(filtered["hasOlder"], true);
    let first = paired_read(
        &mut link,
        page("before", cursor(hidden_seq)),
        "fetch_agent_timeline_response",
    )
    .await?;
    assert_eq!(first["startCursor"], cursor(question_seq));
    assert_eq!(first["hasOlder"], false);
    assert!(first.to_string().contains("Visible question"));

    let filtered_after = paired_read(
        &mut link,
        page("after", cursor(question_seq)),
        "fetch_agent_timeline_response",
    )
    .await?;
    assert_eq!(filtered_after["entries"], json!([]));
    assert_eq!(filtered_after["endCursor"], cursor(hidden_seq));
    assert_eq!(filtered_after["hasNewer"], true);
    let caught_up = paired_read(
        &mut link,
        page("after", cursor(hidden_seq)),
        "fetch_agent_timeline_response",
    )
    .await?;
    assert_eq!(caught_up["endCursor"], cursor(answer_seq));
    assert!(caught_up.to_string().contains("Visible answer"));
    let at_end = paired_read(
        &mut link,
        page("after", cursor(end_seq)),
        "fetch_agent_timeline_response",
    )
    .await?;
    assert_eq!(at_end["entries"], json!([]));
    assert_eq!(at_end["endCursor"], cursor(end_seq));
    assert_eq!(at_end["hasNewer"], false);
    let at_start = paired_read(
        &mut link,
        page("before", cursor(question_seq)),
        "fetch_agent_timeline_response",
    )
    .await?;
    assert_eq!(at_start["entries"], json!([]));
    assert_eq!(at_start["startCursor"], cursor(question_seq));
    assert_eq!(at_start["hasOlder"], false);

    let stale = json!({"epoch":format!("ep-{id}-150"),"seq":question_seq});
    for direction in ["before", "after"] {
        let reset = paired_read(
            &mut link,
            page(direction, stale.clone()),
            "fetch_agent_timeline_response",
        )
        .await?;
        assert_eq!(reset["staleCursor"], true);
        assert_eq!(reset["reset"], true);
        assert_eq!(reset["endCursor"], cursor(end_seq));
    }
    let gap = paired_read(
        &mut link,
        page("after", cursor(end_seq + 5)),
        "fetch_agent_timeline_response",
    )
    .await?;
    assert_eq!(gap["gap"], true);
    assert_eq!(gap["reset"], true);
    assert_eq!(gap["endCursor"], cursor(end_seq));
    let other_cursor = json!({"epoch":format!("ep-{outside_id}-1"),"seq":question_seq});
    let mut hostile = registry.connect(&registration.id).await?;
    let cross_agent = paired_read(&mut hostile, page("before", other_cursor), "rpc_error").await;
    assert!(cross_agent.is_err());

    for query in [
        json!({"type":"fetch_agent_timeline_request","agentId":id,"direction":"before","requestId":"malformed"}),
        json!({"type":"fetch_agent_timeline_request","agentId":id,"direction":"after","requestId":"malformed"}),
        json!({"type":"fetch_agent_timeline_request","agentId":id,"direction":"tail","cursor":cursor(end_seq),"requestId":"malformed"}),
        json!({"type":"fetch_agent_timeline_request","agentId":id,"direction":"before","cursor":cursor(end_seq),"requestId":"malformed","limit":0}),
    ] {
        assert!(Operation::directory_read(query).is_err());
    }
    for query in [
        json!({"type":"fetch_agent_request","agentId":outside_id}),
        json!({"type":"fetch_agent_request","agentId":archived_id}),
        json!({"type":"fetch_agent_timeline_request","agentId":archived_id}),
        json!({"type":"fetch_workspace_request","workspaceId":ws_outside}),
        json!({"type":"fetch_workspace_request","workspaceId":archived_ws_id}),
    ] {
        let mut link = registry.connect(&registration.id).await?;
        let error = paired_read(&mut link, query, "rpc_error").await;
        if let Err(error) = error {
            let message = error.to_string();
            assert!(message.contains("host_operation_failed"), "{message}");
            assert!(!message.contains(READ_ERROR));
        }
    }

    // A visible agent row in an archived workspace cannot be read even when
    // the access policy currently permits that workspace.
    policy.0.lock().unwrap().workspace = archived_ws_id.into();
    for kind in ["fetch_agent_request", "fetch_agent_timeline_request"] {
        let mut link = registry.connect(&registration.id).await?;
        let op = Operation::directory_read(json!({
            "type":kind,"agentId":archived_workspace_agent,"requestId":"archived-parent",
        }))?;
        let error = link.request(op).await.unwrap_err().to_string();
        assert!(error.contains("host_operation_failed"));
    }
    policy.0.lock().unwrap().workspace = ws.into();

    // Each method is permitted once, then revoked during the same request.
    // The returned data must be withheld even though the lookup succeeded.
    for method in ["agent.logs", "fetch_agent_timeline_request"] {
        {
            let mut rules = policy.0.lock().unwrap();
            rules.checked.clear();
            rules.deny = Some((method.into(), 2));
        }
        let mut link = registry.connect(&registration.id).await?;
        let mut request = page("before", cursor(end_seq));
        request["requestId"] = json!("revoked");
        let error = link
            .request(Operation::directory_read(request)?)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("host_operation_failed") && !error.contains(READ_ERROR),
            "{error}"
        );
        let checked = &policy.0.lock().unwrap().checked;
        assert_eq!(checked.iter().filter(|(name, _)| name == method).count(), 2);
        assert!(
            checked
                .iter()
                .filter(|(name, _)| name == method)
                .all(|(_, args)| args["agentId"] == id && args["cursor"] == cursor(end_seq))
        );
    }
    daemon.stop(&mut owner).await?;
    let _ = stop_relay.send(());
    tokio::time::timeout(Duration::from_secs(5), relay_task).await???;
    Ok(())
}
