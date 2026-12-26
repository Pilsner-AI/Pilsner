//! Spoken prompts and interruption must use the selected agent's current authority.
#![cfg(unix)]
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use self::daemon_fixture::DaemonFixture;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const DEADLINE: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_millis(15);
const TRANSCRIPT: &str = "private spoken policy fixture";
const PYTHON: &str = "/usr/bin/python3";

#[derive(Default)]
struct VoicePolicy(Mutex<Rules>);

#[derive(Default)]
struct Rules {
    target: Value,
    deny: Option<&'static str>,
    denied: usize,
}

impl VoicePolicy {
    fn deny(&self, action: Option<&'static str>) {
        let mut rules = self.0.lock().unwrap();
        rules.deny = action;
        rules.denied = 0;
    }

    fn assert_denied(&self, action: &str) {
        let rules = self.0.lock().unwrap();
        assert_eq!(rules.deny, Some(action));
        assert!(rules.denied > 0, "{action} did not reach resolved policy");
    }
}

impl AccessPolicy for VoicePolicy {
    fn authorize(
        &self,
        origin: Origin,
        _: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        ensure!(origin == Origin::Local, "expected local test owner");
        if matches!(
            method,
            "voice.listen" | "voice.transcribe" | "agent.send" | "agent.stop"
        ) {
            let mut rules = self.0.lock().unwrap();
            for field in ["id", "agentId", "workspaceId"] {
                ensure!(
                    input[field].is_string() && input[field] == rules.target[field],
                    "expected selected agent's resolved {field} for {method}"
                );
            }
            if rules.deny == Some(method) {
                rules.denied += 1;
                bail!("fixture policy denied {method}");
            }
        }
        Ok(())
    }
}

async fn receive(client: &mut Client, kind: &str, request_id: Option<&str>) -> Result<Value> {
    timeout(DEADLINE, async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            assert!(!frame.to_string().contains(TRANSCRIPT), "{frame}");
            assert_ne!(message["type"], "transcription_result", "{frame}");
            if kind == "pong" {
                assert_ne!(message["type"], "voice_input_state", "{frame}");
            }
            if message["type"] == kind
                && request_id.is_none_or(|id| message["payload"]["requestId"] == id)
            {
                return Ok(message["payload"].clone());
            }
            ensure!(
                message["type"] != "error",
                "unexpected session error: {frame}"
            );
        }
    })
    .await
    .with_context(|| format!("waiting for {kind} ({request_id:?})"))?
}

async fn set_mode(client: &mut Client, id: &str, request_id: &str) -> Result<Value> {
    client
        .send_session(json!({
            "type":"set_voice_mode", "enabled":true, "agentId":id, "requestId":request_id
        }))
        .await?;
    receive(client, "set_voice_mode_response", Some(request_id)).await
}

#[tokio::test]
async fn speech_settings_advertise_only_to_owner_and_keep_credentials_private() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("host");
    pilsner_daemon::init_home(&home)?;
    let models_dir = root.path().join("private-speech-model-root");
    let password = "isolated-voice-password";
    let password_file = home.join("fixture-password");
    fs::write(&password_file, password)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&password_file, fs::Permissions::from_mode(0o600))?;
    }
    fs::write(
        home.join("config.json"),
        json!({
            "passwordFile":password_file, "listen":"127.0.0.1:0",
            "features":{"localModelsDir":models_dir}
        })
        .to_string(),
    )?;
    let daemon =
        DaemonFixture::start(&home, pilsner_daemon::serve(home.clone(), None, None)).await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token)).await?;
    let mut viewer = Client::connect(&url, Auth::Password(password.into())).await?;
    assert_eq!(owner.info["features"]["speechSettings"], true);
    assert_ne!(viewer.info["features"]["speechSettings"], true);
    let secret = "synthetic-key-not-returned";
    let change = json!({"type":"set_daemon_config_request","requestId":"save","config":{
        "features":{"voiceMode":{"tts":{"provider":"openai","apiKey":secret},
            "llm":{"provider":"codex","model":"private-voice-model"}}}
    }});
    viewer.send_session(change.clone()).await?;
    assert_eq!(
        receive(&mut viewer, "rpc_error", Some("save")).await?["code"],
        "forbidden"
    );
    owner.send_session(change).await?;
    assert!(
        !receive(&mut owner, "set_daemon_config_response", Some("save"))
            .await?
            .to_string()
            .contains(secret)
    );
    for (client, expected) in [(&mut owner, true), (&mut viewer, false)] {
        client
            .send_session(json!({"type":"get_daemon_config_request","requestId":"read"}))
            .await?;
        let config = receive(client, "get_daemon_config_response", Some("read")).await?;
        assert_eq!(
            config["config"]["features"]["voiceMode"]["tts"]["hasApiKey"] == true,
            expected
        );
        assert!(!config.to_string().contains(secret));
        assert!(!config.to_string().contains("private-speech-model-root"));
        assert_eq!(config["config"]["features"].is_object(), expected);
        assert_eq!(
            config["config"]["features"]["voiceMode"]["llm"]["model"] == "private-voice-model",
            expected
        );
    }
    let persisted: Value = serde_json::from_slice(&fs::read(home.join("config.json"))?)?;
    assert!(persisted.to_string().contains(secret));
    assert_eq!(
        persisted["features"]["voiceMode"]["llm"],
        json!({"provider":"codex","model":"private-voice-model"})
    );
    daemon.stop(&mut owner).await
}

fn utterance() -> Value {
    let pcm = 3000_i16.to_le_bytes().repeat(4800);
    json!({
        "type":"voice_audio_chunk",
        "format":"audio/pcm;rate=16000;bits=16",
        "audio":STANDARD.encode(pcm),
        "isLast":true
    })
}

async fn expect_voice_error(client: &mut Client) -> Result<()> {
    let error = receive(client, "error", None).await?;
    assert!(
        error["message"].as_str().is_some_and(|s| !s.is_empty()),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn spoken_prompts_and_abort_require_current_scoped_authority() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let other_dir = dir.path().join("other");
    fs::create_dir(&other_dir)?;
    pilsner_daemon::init_home(&home)?;

    let provider =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../providers/tests/permissions_fixture.py");
    let entered = dir.path().join("transcriber-entered");
    let release = dir.path().join("transcriber-release");
    let transcriber = r#"
import pathlib, sys, time
entered, release = map(pathlib.Path, sys.argv[1:3])
assert sys.stdin.buffer.read(4) == b'RIFF'
sys.stdin.buffer.read()
entered.touch()
for _ in range(3000):
    if release.exists():
        print(sys.argv[3])
        break
    time.sleep(0.01)
else:
    raise RuntimeError('transcriber fixture did not receive release')
"#;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0",
            "voiceInput":true,
            "voice":{"executable":"/bin/false","args":[]},
            "dictation":{
                "executable":PYTHON,
                "args":["-c",transcriber,entered,release,TRANSCRIPT]
            },
            "providers":{"codex":{
                "command":PYTHON,"args":["-B",provider,"codex"],
                "env":{"PILSNER_PERMISSION_FIXTURE":"file"}
            }}
        }))?,
    )?;
    let policy = Arc::new(VoicePolicy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut owner = Client::connect(&url, Auth::Local(token.clone())).await?;
    let mut voice = Client::connect(&url, Auth::Local(token)).await?;
    let agent = owner
        .request(
            "agent.create",
            json!({"cwd":dir.path(),"provider":"codex","prompt":"Keep this turn open"}),
        )
        .await?;
    let id = agent["id"].as_str().context("selected agent ID")?;
    let permission = timeout(DEADLINE, async {
        loop {
            let list = owner.request("permission.list", json!({"id":id})).await?;
            if let Some(request) = list[0]["id"].as_str() {
                return Ok::<_, anyhow::Error>(request.to_owned());
            }
            sleep(TICK).await;
        }
    })
    .await
    .context("waiting for the synthetic provider's permission request")??;
    let foreign = owner
        .request(
            "agent.create",
            json!({"cwd":other_dir,"provider":"codex","title":"Other agent"}),
        )
        .await?;
    let foreign_id = foreign["id"].as_str().context("other agent ID")?;
    assert!(agent["workspaceId"].is_string());
    assert_ne!(agent["workspaceId"], foreign["workspaceId"]);
    policy.0.lock().unwrap().target = json!({
        "id": id, "agentId": id, "workspaceId": agent["workspaceId"]
    });

    for action in ["voice.listen", "voice.transcribe", "agent.send"] {
        policy.deny(Some(action));
        let rejected = set_mode(&mut voice, id, action).await?;
        assert_eq!(rejected["accepted"], false, "{rejected}");
        assert_eq!(rejected["enabled"], false, "{rejected}");
        policy.assert_denied(action);
    }
    policy.deny(None);
    let enabled = set_mode(&mut voice, id, "enable").await?;
    assert_eq!(enabled["accepted"], true, "{enabled}");
    assert_eq!(enabled["enabled"], true, "{enabled}");
    assert_eq!(enabled["agentId"], id, "{enabled}");

    let switched = set_mode(&mut voice, foreign_id, "foreign").await?;
    assert_eq!(switched["accepted"], false, "{switched}");
    assert_eq!(switched["enabled"], true, "{switched}");
    assert_eq!(switched["agentId"], id, "{switched}");
    let mut spoofed = utterance();
    spoofed["agentId"] = json!(foreign_id);
    voice.send_session(spoofed).await?;
    expect_voice_error(&mut voice).await?;
    assert!(
        !entered.exists(),
        "a chunk with an agent override reached the transcriber"
    );

    policy.deny(Some("agent.stop"));
    voice.send_session(json!({"type":"abort_request"})).await?;
    expect_voice_error(&mut voice).await?;
    policy.assert_denied("agent.stop");
    let permissions = owner.request("permission.list", json!({"id":id})).await?;
    assert!(
        permissions
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == permission)
    );

    // A rejected onset cannot be completed later under a different policy.
    let mut onset = utterance();
    onset["isLast"] = json!(false);
    voice.send_session(onset).await?;
    expect_voice_error(&mut voice).await?;
    policy.deny(None);
    let mut flush = utterance();
    flush["audio"] = json!("");
    voice.send_session(flush).await?;
    voice
        .send_session(json!({"type":"ping","requestId":"discarded"}))
        .await?;
    receive(&mut voice, "pong", Some("discarded")).await?;
    assert!(!entered.exists());

    // Reloading the command invalidates the old capture. Re-enabling the
    // same target must adopt the new command without relinquishing ownership.
    let config_path = home.join("config.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path)?)?;
    let reloaded = dir.path().join("new-transcriber-entered");
    config["dictation"]["args"][2] = json!(reloaded);
    fs::write(config_path, serde_json::to_vec(&config)?)?;
    owner.request("reload", json!({})).await?;
    voice.send_session(utterance()).await?;
    expect_voice_error(&mut voice).await?;
    assert_eq!(set_mode(&mut voice, id, "rebind").await?["accepted"], true);
    voice.send_session(utterance()).await?;
    assert_eq!(
        receive(&mut voice, "voice_input_state", None).await?["isSpeaking"],
        true
    );
    timeout(DEADLINE, async {
        while !reloaded.exists() {
            sleep(TICK).await;
        }
    })
    .await
    .context("waiting for the transcriber to read the synthetic WAV")?;
    assert!(!entered.exists());

    // Revoke send after the transcriber has started, then let it return private text.
    policy.deny(Some("agent.send"));
    fs::write(release, [])?;
    assert_eq!(
        receive(&mut voice, "voice_input_state", None).await?["isSpeaking"],
        false
    );
    expect_voice_error(&mut voice).await?;
    policy.assert_denied("agent.send");

    // Check the rest of the session through a correlation fence for stray text.
    voice
        .send_session(json!({"type":"ping","requestId":"after-refusal"}))
        .await?;
    receive(&mut voice, "pong", Some("after-refusal")).await?;
    for (agent, user_messages) in [(id, 1), (foreign_id, 0)] {
        assert_eq!(
            owner.request("queue.list", json!({"id":agent})).await?,
            json!([])
        );
        let log = owner.request("agent.logs", json!({"id":agent})).await?;
        assert!(!log.to_string().contains(TRANSCRIPT), "{log}");
        assert_eq!(
            log.as_array()
                .unwrap()
                .iter()
                .filter(|event| event["kind"] == "user_message")
                .count(),
            user_messages
        );
    }

    // The denied abort left the permission pending, but the later authorized
    // speech onset interrupted that turn. A stale reply must not revive it.
    let permissions = owner.request("permission.list", json!({"id":id})).await?;
    assert_eq!(permissions, json!([]));
    assert!(
        owner
            .request(
                "permission.resolve",
                json!({"id":id,"requestId":permission,"choice":"deny"}),
            )
            .await
            .is_err()
    );
    voice.close().await?;
    daemon.stop(&mut owner).await
}
