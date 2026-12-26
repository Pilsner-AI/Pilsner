#![cfg(unix)]

use pilsner_catalog::{Adapter, Catalog, CatalogConfig, DiscoveryContext, Profile};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;

fn fixture(root: &Path, name: &str, script: &str) -> PathBuf {
    let path = root.join(name);
    fs::write(&path, format!("#!/usr/bin/python3\n{script}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn context(root: &TempDir) -> DiscoveryContext {
    DiscoveryContext::new(root.path(), root.path().as_os_str())
}

#[tokio::test]
async fn mock_lists_the_built_in_command_without_executable_discovery() {
    let root = TempDir::new().unwrap();
    let profile = Profile::new(Adapter::Mock, "missing-mock");
    let mut disabled = profile.clone();
    disabled.enabled = false;
    let catalog = Catalog::new(CatalogConfig {
        profiles: [("mock".into(), profile), ("disabled-mock".into(), disabled)].into(),
        ..CatalogConfig::default()
    })
    .unwrap();
    assert_eq!(
        serde_json::to_value(catalog.commands("mock", &context(&root)).await.unwrap()).unwrap(),
        json!([{"name":"mock","description":"Reply without starting a turn","argumentHint":"handled-command","kind":"command"}])
    );
    assert!(
        catalog
            .commands("disabled-mock", &context(&root))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn codex_lists_enabled_skills_without_starting_a_thread_and_reuses_the_inventory() {
    let root = TempDir::new().unwrap();
    fixture(
        root.path(),
        "codex",
        r#"
import json, os, pathlib, sys
assert sys.argv[1:] == ["app-server"]
with pathlib.Path("starts").open("a") as starts: starts.write("started\n")
send = lambda value: print(json.dumps(value), flush=True)
read = lambda: json.loads(sys.stdin.readline())
init = read()
assert init["method"] == "initialize"
send({"id":init["id"],"result":{}})
assert read()["method"] == "initialized"
request = read()
assert request["method"] == "skills/list" and request["params"] == {"cwds":[os.getcwd()]}
send({"id":request["id"],"result":{"data":[{"skills":[
    {"name":"disabled","path":"/hidden","enabled":False},
    {"name":"bad name","path":"/bad"},
    {"name":"missing-path"},
    {"name":"fixture","path":"/first","shortDescription":"Fixture skill"},
]}, {"skills":[{"name":"fixture","path":"/duplicate","description":"Duplicate"}]}]}})
assert not sys.stdin.readline()
"#,
    );
    let catalog = Catalog::new(CatalogConfig::default()).unwrap();
    let mut context = context(&root);
    context.max_age = Duration::ZERO;
    let (first, second) = tokio::join!(
        catalog.commands("codex", &context),
        catalog.commands("codex", &context)
    );
    let first = first.unwrap();
    assert_eq!(first, second.unwrap());
    assert_eq!(
        serde_json::to_value(first).unwrap(),
        json!([
            {"name":"fixture","description":"Fixture skill","argumentHint":"","kind":"skill"}
        ])
    );
    assert_eq!(
        fs::read_to_string(root.path().join("starts")).unwrap(),
        "started\n"
    );
}

#[tokio::test]
async fn acp_uses_the_latest_matching_advertisement_and_closes_the_temporary_session() {
    let root = TempDir::new().unwrap();
    let program = fixture(
        root.path(),
        "agent",
        r#"
import json, os, pathlib, sys, time
assert os.environ["NO_BROWSER"] == "true"
send = lambda value: print(json.dumps(value), flush=True)
read = lambda: json.loads(sys.stdin.readline())
update = lambda session, commands: send({"method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"available_commands_update","availableCommands":commands}}})
init = read()
assert init["method"] == "initialize" and init["params"]["protocolVersion"] == 1
assert init["params"]["clientCapabilities"] == {}
send({"id":init["id"],"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"close":{}}}}})
session = read()
assert session["method"] == "session/new" and session["params"] == {"cwd":os.getcwd(),"mcpServers":[]}
update("mine", [{"name":"early","description":"Early command"}])
update("someone-else", [])
send({"method":"fs/read_text_file","id":999,"params":{"path":"irrelevant"}})
assert read()["error"]["code"] == -32601
send({"id":session["id"],"result":{"sessionId":"mine"}})
time.sleep(0.1)
update("mine", [{"name":"early","description":"Early command"},{"name":"late","description":"Late command","input":{"hint":"<file>"}}])
close = read()
assert close["method"] == "session/close" and close["params"]["sessionId"] == "mine"
# Simulate a provider whose cleanup work outlasts the old 100 ms allowance.
time.sleep(0.2)
pathlib.Path("closed").write_text("yes")
send({"id":close["id"],"result":{}})
assert not sys.stdin.readline()
# Close acknowledgement can precede final output and durable session cleanup.
# Write more than a pipe buffer after EOF, then outlast the former exit timer.
sys.stdout.write(" " * (256 * 1024))
sys.stdout.flush()
time.sleep(1.15)
pathlib.Path("exited").write_text("yes")
"#,
    );
    let catalog = Catalog::new(CatalogConfig {
        profiles: [(
            "fixture".into(),
            Profile::new(Adapter::Acp, program.clone()),
        )]
        .into(),
        ..Default::default()
    })
    .unwrap();
    assert!(
        catalog
            .commands("fixture", &context(&root))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!root.path().join("closed").exists());
    let mut profile = Profile::new(Adapter::Acp, program);
    profile.probe = true;
    let catalog = Catalog::new(CatalogConfig {
        profiles: [("fixture".into(), profile)].into(),
        ..Default::default()
    })
    .unwrap();
    let commands = catalog.commands("fixture", &context(&root)).await.unwrap();
    assert_eq!(
        serde_json::to_value(commands).unwrap(),
        json!([
            {"name":"early","description":"Early command","argumentHint":"","kind":"command"},
            {"name":"late","description":"Late command","argumentHint":"<file>","kind":"command"},
        ])
    );
    assert!(root.path().join("closed").exists());
    assert_eq!(
        fs::read_to_string(root.path().join("exited")).unwrap(),
        "yes"
    );
}

#[tokio::test]
async fn acp_retains_an_advertisement_received_before_session_creation_returns() {
    let root = TempDir::new().unwrap();
    let program = fixture(
        root.path(),
        "early",
        r#"
import json, sys
send = lambda value: print(json.dumps(value), flush=True)
init = json.loads(sys.stdin.readline())
send({"id":init["id"],"result":{"protocolVersion":1}})
session = json.loads(sys.stdin.readline())
send({"method":"session/update","params":{"sessionId":"mine","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"early","description":"Before response"}]}}})
send({"method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"ignore"}]}}})
send({"id":session["id"],"result":{"sessionId":"mine"}})
"#,
    );
    let mut profile = Profile::new(Adapter::Acp, program);
    profile.probe = true;
    let catalog = Catalog::new(CatalogConfig {
        profiles: [("fixture".into(), profile)].into(),
        ..Default::default()
    })
    .unwrap();
    let commands = catalog.commands("fixture", &context(&root)).await.unwrap();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, "early");
}

#[tokio::test]
async fn pi_and_omp_use_their_distinct_native_rpc_methods() {
    let root = TempDir::new().unwrap();
    let program = fixture(
        root.path(),
        "rpc",
        r#"
import json, os, sys
mode = os.environ["FIXTURE_MODE"]
assert sys.argv[1:] == ["--mode", mode, "--no-session"] + (["--no-title"] if mode == "rpc-ui" else [])
expected = "get_available_commands" if mode == "rpc-ui" else "get_commands"
request = json.loads(sys.stdin.readline())
assert request["type"] == expected
print(json.dumps({"id":request["id"],"type":"response","command":expected,"success":True,"data":{"commands":[
    {"name":"learn","source":"skill"},
    {"name":"run","source":"extension","description":"Run it","input":{"hint":"<args>"}}
]}}), flush=True)
assert not sys.stdin.readline()
"#,
    );
    let profiles = [(Adapter::Pi, "rpc"), (Adapter::Omp, "rpc-ui")].map(|(adapter, mode)| {
        let mut profile = Profile::new(adapter, program.clone());
        profile.probe = true;
        profile.env.insert("FIXTURE_MODE".into(), mode.into());
        (mode.into(), profile)
    });
    let catalog = Catalog::new(CatalogConfig {
        profiles: profiles.into(),
        ..Default::default()
    })
    .unwrap();
    for provider in ["rpc", "rpc-ui"] {
        let commands = catalog.commands(provider, &context(&root)).await.unwrap();
        assert_eq!(
            serde_json::to_value(commands).unwrap(),
            json!([
                {"name":"learn","description":"skill","argumentHint":"","kind":"skill"},
                {"name":"run","description":"Run it","argumentHint":"<args>","kind":"command"},
            ])
        );
    }
}

#[tokio::test]
async fn a_timed_out_probe_is_throttled_and_an_executable_change_invalidates_it() {
    let root = TempDir::new().unwrap();
    fixture(
        root.path(),
        "pi",
        r#"
import json, pathlib, sys, time
assert json.loads(sys.stdin.readline())["type"] == "get_commands"
with pathlib.Path("starts").open("a") as starts: starts.write("started\n")
print("fixture stderr", file=sys.stderr, flush=True)
time.sleep(30)
"#,
    );
    let catalog = Catalog::new(CatalogConfig::default()).unwrap();
    let mut context = context(&root);
    context.timeout = Duration::from_millis(500);
    context.max_age = Duration::ZERO;
    for _ in 0..2 {
        let err = catalog.commands("pi", &context).await.unwrap_err();
        assert_eq!(err.to_string(), "Provider command discovery timed out");
    }
    assert_eq!(
        fs::read_to_string(root.path().join("starts")).unwrap(),
        "started\n"
    );
    let replacement = fixture(
        root.path(),
        "replacement",
        r#"
import json, sys
request = json.loads(sys.stdin.readline())
print(json.dumps({"id":request["id"],"type":"response","command":"get_commands","success":True,"data":{"commands":[]}}), flush=True)
"#,
    );
    fs::rename(replacement, root.path().join("pi")).unwrap();
    assert!(catalog.commands("pi", &context).await.unwrap().is_empty());
}
