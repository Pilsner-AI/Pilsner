#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{init_home, serve};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};

async fn connect(home: &Path) -> Result<(DaemonFixture, Client)> {
    let daemon = DaemonFixture::start(home, serve(home.to_owned(), None, None)).await?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    client.request("daemon.diagnostics", json!({})).await?;
    Ok((daemon, client))
}

async fn logs(
    client: &mut Client,
    id: &str,
    ready: impl Fn(&[Value]) -> bool,
) -> Result<Vec<Value>> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let result = client.request("agent.logs", json!({"id":id})).await?;
            let rows = result.as_array().unwrap();
            if ready(rows) {
                return Ok(rows.clone());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?
}

fn count(rows: &[Value], kind: &str) -> usize {
    rows.iter().filter(|row| row["kind"] == kind).count()
}

fn reply(rows: &[Value]) -> String {
    rows.iter()
        .filter(|row| row["kind"] == "text_delta")
        .filter_map(|row| row["data"]["text"].as_str())
        .collect()
}

#[tokio::test]
async fn only_reserved_schedule_sends_start_heartbeat_turns() -> Result<()> {
    use pilsner_automation::{Spec, Store, Target, Trigger};

    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        json!({"listen":"127.0.0.1:0","providers":{"mock":{"adapter":"mock","probe":false}}})
            .to_string(),
    )?;
    let (daemon, mut client) = connect(&home).await?;
    let agent = client
        .request(
            "agent.create",
            json!({
                "provider":"mock","cwd":fixture.path(),"model":"e2e-fast-stream"
            }),
        )
        .await?;
    let id = agent["id"].as_str().unwrap();
    let params = json!({"id":id,"prompt":"Check the work"});
    let mut bogus = params.clone();
    bogus["scheduleDispatchToken"] = json!("00000000000000000000000000000000");
    assert!(
        client
            .request_keyed("agent.send", bogus, "automation-forged")
            .await
            .is_err()
    );
    client
        .request_keyed("agent.send", params, "automation-ordinary")
        .await?;
    let rows = logs(&mut client, id, |rows| count(rows, "completed") == 1).await?;
    assert_eq!(count(&rows, "user_message"), 1);
    assert_eq!(count(&rows, "tool_call"), 0);

    let schedule = Store::open(&home)?.add(
        Spec {
            name: "Check the work".into(),
            target: Target::Agent { id: id.into() },
            prompt: "Check the work".into(),
            trigger: Trigger::Heartbeat { seconds: 10 },
        },
        false,
        chrono::Utc::now().timestamp(),
    )?;
    client
        .send_session(json!({
            "type":"schedule/run-once","scheduleId":schedule.id,"requestId":"run-schedule"
        }))
        .await?;
    let rows = logs(&mut client, id, |rows| count(rows, "completed") == 2).await?;
    let trigger = rows.iter().find(|row| row["kind"] == "tool_call").unwrap();
    assert_eq!(trigger["data"]["name"], "heartbeat");
    assert_eq!(trigger["data"]["detail"]["label"], "Check the work");
    assert_eq!(count(&rows, "user_message"), 1);
    assert!(
        rows.iter().any(|row| row["kind"] == "turn_started"
            && row["data"]["turnId"] == trigger["data"]["turnId"])
    );
    daemon.stop(&mut client).await
}

#[tokio::test]
async fn mock_handled_commands_keep_the_active_turn_and_replay_without_duplication() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{"mock":{"adapter":"mock","probe":false}}
        }))?,
    )?;
    let (daemon, mut client) = connect(&home).await?;
    let agent = client
        .request("agent.create", json!({
            "provider":"mock","cwd":fixture.path(),"model":"one-minute-stream","prompt":"Stay running"
        }))
        .await?;
    let id = agent["id"].as_str().unwrap();
    logs(&mut client, id, |rows| count(rows, "text_delta") > 0).await?;
    let request = json!({
        "id":id,"prompt":"/mock handled-command","clientMessageId":"mock-command-client",
        "activeTurnBehavior":"interrupt"
    });
    let first = client
        .request_keyed("agent.send", request.clone(), "mock-command")
        .await?;
    assert_eq!(
        client.request("agent.get", json!({"id":id})).await?["status"],
        "running"
    );
    let rows = logs(&mut client, id, |rows| {
        count(rows, "handled_assistant_message") == 1
    })
    .await?;
    assert_eq!(count(&rows, "user_message"), 1);
    assert_eq!(count(&rows, "cancelled"), 0);
    assert_eq!(
        rows.iter()
            .find(|row| row["kind"] == "handled_user_message")
            .unwrap()["data"],
        json!({"text":"/mock handled-command","clientMessageId":"mock-command-client"})
    );
    assert_eq!(
        rows.iter()
            .find(|row| row["kind"] == "handled_assistant_message")
            .unwrap()["data"]["text"],
        "Mock command handled"
    );
    client.request("agent.stop", json!({"id":id})).await?;
    logs(&mut client, id, |rows| count(rows, "cancelled") == 1).await?;
    daemon.stop(&mut client).await?;

    let (daemon, mut client) = connect(&home).await?;
    let retry = client
        .request_keyed("agent.send", request, "mock-command")
        .await?;
    assert_eq!(first["messageId"], retry["messageId"]);
    let rows = logs(&mut client, id, |rows| count(rows, "cancelled") == 1).await?;
    assert_eq!(count(&rows, "handled_user_message"), 1);
    assert_eq!(count(&rows, "handled_assistant_message"), 1);
    assert_eq!(
        client.request("agent.get", json!({"id":id})).await?["status"],
        "idle"
    );
    daemon.stop(&mut client).await
}

#[tokio::test]
async fn mock_rewind_retires_a_provider_turn_but_not_an_earlier_handled_command() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{"mock":{"adapter":"mock","probe":false}}
        }))?,
    )?;
    let (daemon, mut client) = connect(&home).await?;
    let agent = client
        .request(
            "agent.create",
            json!({
                "provider":"mock","cwd":fixture.path(),"prompt":"first"
            }),
        )
        .await?;
    let id = agent["id"].as_str().unwrap();
    logs(&mut client, id, |rows| count(rows, "completed") == 1).await?;
    client
        .request(
            "agent.send",
            json!({"id":id,"prompt":"/mock handled-command"}),
        )
        .await?;
    client
        .request("agent.send", json!({"id":id,"prompt":"second"}))
        .await?;
    let rows = logs(&mut client, id, |rows| count(rows, "completed") == 2).await?;
    let find_prompt = |kind: &str, prompt: &str| {
        rows.iter()
            .find(|row| row["kind"] == kind && row["data"]["text"] == prompt)
            .unwrap()["seq"]
            .as_i64()
            .unwrap()
    };
    let command = find_prompt("handled_user_message", "/mock handled-command");
    let second = find_prompt("user_message", "second");
    let rewind = |seq| json!({"id":id,"messageId":format!("prompt:{seq}"),"mode":"conversation"});
    assert!(
        client
            .request_keyed("agent.rewind", rewind(command), "command")
            .await
            .is_err()
    );
    assert_eq!(
        client
            .request_keyed("agent.rewind", rewind(second), "provider")
            .await?["ok"],
        true
    );
    assert_eq!(
        client
            .request_keyed("agent.rewind", rewind(second), "provider")
            .await?["replayed"],
        true
    );
    let revised = logs(&mut client, id, |rows| count(rows, "rewind") == 1).await?;
    assert_eq!(count(&revised, "handled_user_message"), 1);
    assert_eq!(count(&revised, "user_message"), 1);
    daemon.stop(&mut client).await
}

#[tokio::test]
async fn mock_browser_options_stream_for_real_and_restore_response_sequence() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{"mock":{"adapter":"mock","probe":false}}
        }))?,
    )?;
    let (daemon, mut client) = connect(&home).await?;
    let create = |provider, options: Value| {
        json!({
            "provider":provider,"cwd":fixture.path(),"featureValues":options
        })
    };
    let stream = json!({
        "mockStreamingAssistantResponse":"Paragraph one.\n\nParagraph two.\n\nParagraph three.",
        "mockStreamingAssistantIntervalMs":100
    });
    assert!(
        client
            .request("agent.create", create("codex", stream.clone()))
            .await
            .is_err()
    );
    assert!(
        client
            .request(
                "agent.create",
                create("mock", json!({"mockStreamingAssistantIntervalMs":0}))
            )
            .await
            .is_err()
    );

    // Use the same scoped session envelope as the browser seed client.
    let request_id = "browser-create-fixture";
    client.send_session(json!({
        "type":"agent.create.request","requestId":request_id,"idempotencyKey":"mock-stream-create",
        "subscribe":false,"config":create("mock", stream.clone())
    })).await?;
    let created = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let message = client.recv().await?;
            let payload = &message["message"]["payload"];
            if payload["requestId"] == request_id {
                return Ok::<_, anyhow::Error>(payload.clone());
            }
        }
    })
    .await??;
    ensure!(
        created["error"].is_null(),
        "fixture create failed: {created}"
    );
    let id = created["agent"]["id"].as_str().unwrap();
    client
        .request(
            "agent.send",
            json!({"id":id,"prompt":"Synthetic question."}),
        )
        .await?;
    let first = logs(&mut client, id, |rows| count(rows, "text_delta") > 0).await?;
    assert_eq!(count(&first, "completed"), 0);
    let terminal = logs(&mut client, id, |rows| count(rows, "completed") == 1).await?;
    assert!(count(&terminal, "text_delta") > 1);
    assert_eq!(reply(&terminal), stream["mockStreamingAssistantResponse"]);
    assert_eq!(count(&terminal, "user_message"), 1);

    let stress = client
        .request("agent.create", create("mock", json!({})))
        .await?;
    let stress_id = stress["id"].as_str().unwrap();
    let prompt = "timeline-pagination-turn-39: emit 1 coalesced agent stream updates";
    client
        .request("agent.send", json!({"id":stress_id,"prompt":prompt}))
        .await?;
    let history = logs(&mut client, stress_id, |rows| count(rows, "completed") == 1).await?;
    assert_eq!(reply(&history), "stress-update-0");
    assert_eq!(count(&history, "user_message"), 1);
    assert!(!reply(&history).contains(prompt));

    client
        .request(
            "agent.send",
            json!({"id":stress_id,"prompt":"emit 2 agent stream updates"}),
        )
        .await?;
    let history = logs(&mut client, stress_id, |rows| count(rows, "completed") == 2).await?;
    let todos: Vec<_> = history
        .iter()
        .filter(|row| row["kind"] == "todo")
        .map(|row| (&row["data"]["text"], &row["data"]["completed"]))
        .collect();
    assert_eq!(
        todos,
        [
            (&json!("stress-update-0"), &json!(true)),
            (&json!("stress-update-1"), &json!(false))
        ]
    );
    assert_eq!(reply(&history), "stress-update-0");

    let agent = client.request("agent.create",create("mock",json!({
        "mockAssistantResponse":"default answer","mockAssistantResponses":["first answer","second answer"]
    }))).await?;
    let id = agent["id"].as_str().unwrap();
    client
        .request("agent.send", json!({"id":id,"prompt":"First prompt"}))
        .await?;
    let first = logs(&mut client, id, |rows| count(rows, "completed") == 1).await?;
    assert_eq!(reply(&first), "first answer");
    daemon.stop(&mut client).await?;

    let (daemon, mut client) = connect(&home).await?;
    client
        .request("agent.send", json!({"id":id,"prompt":"Second prompt"}))
        .await?;
    let second = logs(&mut client, id, |rows| count(rows, "completed") == 2).await?;
    assert_eq!(reply(&second), "first answersecond answer");
    client
        .request("agent.send", json!({"id":id,"prompt":"Third prompt"}))
        .await?;
    let third = logs(&mut client, id, |rows| count(rows, "completed") == 3).await?;
    assert_eq!(reply(&third), "first answersecond answerdefault answer");
    daemon.stop(&mut client).await
}

#[tokio::test]
async fn mock_rejects_before_prompt_admission_then_runs_the_long_stream_until_stopped() -> Result<()>
{
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{"mock":{"adapter":"mock","probe":false}}
        }))?,
    )?;
    let (daemon, mut client) = connect(&home).await?;
    let draft = json!({
        "provider":"mock","cwd":fixture.path(),"model":"ten-second-stream",
        "featureValues":{"mockPromptRejections":1}
    });
    let mut wrong_provider = draft.clone();
    wrong_provider["provider"] = json!("codex");
    assert!(
        client
            .request("agent.create", wrong_provider)
            .await
            .is_err()
    );
    let agent = client.request("agent.create", draft).await?;
    let id = agent["id"].as_str().unwrap();
    let prompt = "Keep this draft for retry.";
    let rejected = client
        .request_keyed("agent.send", json!({"id":id,"prompt":prompt}), "mock-retry")
        .await
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("Requested mock prompt rejection")
    );
    let empty = client.request("agent.logs", json!({"id":id})).await?;
    let rejected_rows = empty.as_array().unwrap();
    assert_eq!(count(rejected_rows, "user_message"), 0);
    assert_eq!(count(rejected_rows, "turn_started"), 0);
    let transcript: Vec<_> = rejected_rows
        .iter()
        .filter(|row| {
            matches!(
                row["kind"].as_str(),
                Some("handled_user_message" | "handled_assistant_message")
            )
        })
        .collect();
    assert_eq!(transcript.len(), 2);
    assert_eq!(transcript[0]["data"], json!({"text":prompt}));
    assert_eq!(
        transcript[1]["data"]["text"],
        "[System Error] Requested mock prompt rejection"
    );
    assert_eq!(
        client.request("agent.get", json!({"id":id})).await?["status"],
        "idle"
    );

    let accepted = client
        .request_keyed("agent.send", json!({"id":id,"prompt":prompt}), "mock-retry")
        .await?;
    let replay = client
        .request_keyed("agent.send", json!({"id":id,"prompt":prompt}), "mock-retry")
        .await?;
    assert_eq!(accepted["messageId"], replay["messageId"]);
    let running = logs(&mut client, id, |rows| count(rows, "text_delta") >= 2).await?;
    assert_eq!(count(&running, "user_message"), 1);
    assert_eq!(count(&running, "completed"), 0);
    assert_eq!(
        client.request("agent.get", json!({"id":id})).await?["status"],
        "running"
    );
    client.request("agent.stop", json!({"id":id})).await?;
    let cancelled = logs(&mut client, id, |rows| count(rows, "cancelled") == 1).await?;
    assert_eq!(count(&cancelled, "completed"), 0);
    daemon.stop(&mut client).await
}

async fn workspace_status(client: &mut Client, workspace: &str, expected: &[&str]) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(15), async {
        for attempt in 0..500 {
            let request_id = format!("workspace-{attempt}");
            client
                .send_session(json!({"type":"fetch_workspace_request",
                "workspaceId":workspace,"requestId":request_id}))
                .await?;
            loop {
                let frame = client.recv().await?;
                let payload = &frame["message"]["payload"];
                if payload["requestId"] == request_id {
                    if payload["workspace"]["status"]
                        .as_str()
                        .is_some_and(|status| expected.contains(&status))
                    {
                        return Ok(());
                    }
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        anyhow::bail!("workspace did not report {expected:?}")
    })
    .await?
}

#[tokio::test]
async fn mock_catalog_exposes_thinking_and_five_minute_workspace_tracks_live_status() -> Result<()>
{
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{"mock":{"adapter":"mock","command":"/nonexistent/mock-fixture","probe":true}}
        }))?,
    )?;
    let (daemon, mut client) = connect(&home).await?;
    let listings = client.request("provider.list", json!({})).await?;
    let mock = listings["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["provider"] == "mock")
        .unwrap();
    assert_eq!(mock["status"], "ready");
    let models = mock["models"].as_array().unwrap();
    let named = |name: &str| models.iter().find(|model| model["id"] == name).unwrap();
    for model in [named("ten-second-stream"), named("five-minute-stream")] {
        assert_eq!(model["defaultThinkingOptionId"], "low");
        assert_eq!(
            model["thinkingOptions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|choice| choice["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["low", "medium", "high"]
        );
    }
    assert_eq!(
        named("max-only-thinking-stream")["defaultThinkingOptionId"],
        "max"
    );
    assert_eq!(
        named("five-minute-stream")["aliases"],
        json!(["legacy-five-minute-stream"])
    );
    assert!(
        listings["providers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["provider"] != "mock")
            .flat_map(|entry| entry["models"].as_array().into_iter().flatten())
            .all(|model| model["id"] != "five-minute-stream")
    );

    let agent = client
        .request(
            "agent.create",
            json!({
                "provider":"mock","cwd":fixture.path(),"model":"five-minute-stream",
                "prompt":"Keep working on checkout retries"
            }),
        )
        .await?;
    let id = agent["id"].as_str().unwrap();
    let workspace = agent["workspaceId"].as_str().unwrap();
    workspace_status(&mut client, workspace, &["running"]).await?;
    logs(&mut client, id, |rows| count(rows, "text_delta") > 0).await?;
    workspace_status(&mut client, workspace, &["running"]).await?;
    client.request("agent.stop", json!({"id":id})).await?;
    logs(&mut client, id, |rows| count(rows, "cancelled") == 1).await?;
    workspace_status(&mut client, workspace, &["done", "attention"]).await?;
    daemon.stop(&mut client).await
}
