#![cfg(unix)]

use pilsner_catalog::{
    Adapter, Catalog, CatalogConfig, DiscoveryContext, LaunchOptions, Profile, Status,
    acp_templates,
};
use pilsner_providers::Provider;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;

fn fixture(root: &Path, name: &str, source: &str) -> PathBuf {
    let path = root.join(name);
    fs::write(&path, format!("#!/usr/bin/python3\n{source}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn context(root: &Path) -> DiscoveryContext {
    let mut context = DiscoveryContext::new(root, root.as_os_str());
    context.timeout = Duration::from_secs(2);
    context
}

#[tokio::test]
async fn muse_catalog_probes_only_opted_in_profiles_and_never_opens_a_session() {
    let root = TempDir::new().unwrap();
    fixture(
        root.path(),
        "muse",
        r#"
import json, sys
from pathlib import Path
assert sys.argv[1:] == ['wrapper-arg', 'probe-arg', 'serve', '--sandbox-network', 'proxy-only']
def read(): return json.loads(sys.stdin.readline())
def emit(frame): print(json.dumps({'jsonrpc':'2.0', **frame}), flush=True)
with Path('muse-requests').open('a') as log: log.write('start\n')
init = read()
assert init['method'] == 'initialize' and init['params']['clientInfo']['name'] == 'pilsner'
assert init['params']['capabilities'] == {'experimentalApi':True, 'requestedCapabilities':[]}
fingerprint = 'sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f'
if Path('bad-fingerprint').exists():
    emit({'id':init['id'], 'result':{'schema':{'fingerprint':'private-diagnostic'}}})
    assert sys.stdin.readline() == ''
    sys.exit(0)
emit({'id':init['id'], 'result':{'schema':{'fingerprint':fingerprint, 'version':1}}})
assert read() == {'jsonrpc':'2.0', 'method':'initialized', 'params':{}}
request = read()
assert request['method'] == 'model/list' and request['params'] == {}
emit({'id':'unsolicited', 'method':'approval/request', 'params':{}})
denial = read()
assert denial['id'] == 'unsolicited' and denial['error']['code'] == -32601
first = {'modelId':'meta/fixture', 'providerId':'meta', 'displayLabel':'Fixture',
         'isDefault':True, 'contextLimit':32768, 'defaultReasoningEffort':'high',
         'variants':['minimal', 'high'], 'reasoningEffortVariants':{'additive':'ignored'}}
second = {'modelId':'other/test', 'providerId':'other', 'displayLabel':'Other',
          'isDefault':False, 'contextLimit':None, 'variants':'unknown'}
if Path('bad-variants').exists(): first['variants'] = ['private-diagnostic']
emit({'id':request['id'], 'result':{'models':[first, second]}})
assert sys.stdin.readline() == ''
with Path('muse-requests').open('a') as log: log.write('eof\n')
"#,
    );
    let mut ctx = context(root.path());
    ctx.max_age = Duration::ZERO;
    let marker = root.path().join("muse-requests");
    let defaults = Catalog::new(CatalogConfig::default()).unwrap();
    assert!(!defaults.enabled("muse"));
    assert!(
        !defaults
            .refresh(&ctx, "default")
            .await
            .entries
            .iter()
            .any(|item| item.provider == "muse")
    );
    assert!(!marker.exists());

    let mut config = CatalogConfig::default();
    let mut profile = Profile::new(Adapter::Muse, "muse");
    profile.args.push("wrapper-arg".into());
    profile.probe_args.push("probe-arg".into());
    profile.modes = serde_json::from_value(json!([
        {"id":"promptUnmatched","label":"Ask first","icon":"Rocket"}
    ]))
    .unwrap();
    config.profiles.insert("team-muse".into(), profile.clone());
    let unprobed = Catalog::new(config.clone()).unwrap();
    unprobed.refresh(&ctx, "unprobed").await;
    assert!(
        unprobed
            .commands("team-muse", &ctx)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!marker.exists());

    profile.probe = true;
    config.profiles.insert("team-muse".into(), profile);
    let catalog = Catalog::new(config).unwrap();
    let entry = |snapshot: pilsner_catalog::ProviderSnapshot| {
        snapshot
            .entries
            .into_iter()
            .find(|e| e.provider == "team-muse")
            .unwrap()
    };
    let before = entry(catalog.snapshot(&ctx, "before"));
    assert_eq!(before.status, Status::Loading);
    assert_eq!(before.default_mode_id.as_deref(), Some("onRequest"));
    let found = entry(catalog.refresh(&ctx, "probe").await);
    assert_eq!(found.status, Status::Ready, "{:?}", found.error);
    assert_eq!(
        found
            .modes
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["onRequest", "promptUnmatched", "denyUnmatched"]
    );
    assert_eq!(found.modes[1].icon.as_deref(), Some("Rocket"));
    assert_eq!(found.modes[0].icon, None);
    assert_eq!(found.models[0].provider, "team-muse");
    assert_eq!(found.models[0].id, "meta/fixture");
    assert_eq!(found.models[0].label, "Fixture");
    assert!(found.models[0].is_default);
    assert_eq!(found.models[0].context_window_max_tokens, Some(32768));
    assert_eq!(
        found.models[0].default_thinking_option_id.as_deref(),
        Some("high")
    );
    assert_eq!(
        found.models[0]
            .thinking_options
            .iter()
            .map(|o| o.id.as_str())
            .collect::<Vec<_>>(),
        ["minimal", "high"]
    );
    assert_eq!(
        found.models[1]
            .thinking_options
            .iter()
            .map(|o| o.id.as_str())
            .collect::<Vec<_>>(),
        ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"]
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), "start\neof\n");
    assert!(
        catalog
            .commands("team-muse", &ctx)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), "start\neof\n");

    for error in ["bad-fingerprint", "bad-variants"] {
        let flag = root.path().join(error);
        fs::write(&flag, "").unwrap();
        let previous = entry(catalog.refresh(&ctx, error).await);
        assert_eq!(previous.status, Status::Ready);
        assert_eq!(previous.models.len(), 2);
        assert!(
            previous
                .error
                .is_some_and(|e| !e.contains("private-diagnostic"))
        );
        fs::remove_file(flag).unwrap();
    }
}

#[test]
fn muse_launch_maps_known_approval_modes_without_inserting_trust_or_sandbox_flags() {
    let profile = serde_json::from_value(json!({
        "adapter":"muse","command":"muse","args":["--owner-wrapper"],
        "probeArgs":["--probe-only"],"defaultModeId":"denyUnmatched",
        "modes":[{"id":"promptUnmatched","label":"Ask first","args":["--owner-mode-arg"]}]
    }))
    .unwrap();
    let catalog = Catalog::new(CatalogConfig {
        profiles: [("muse".into(), profile)].into(),
        ..Default::default()
    })
    .unwrap();
    let root = TempDir::new().unwrap();
    let launch = |mode_id| {
        catalog.launch(
            "muse",
            root.path(),
            "fixture",
            &LaunchOptions {
                model: Some("meta/fixture".into()),
                mode_id,
                ..Default::default()
            },
        )
    };
    let default = launch(None).unwrap();
    assert_eq!(default.provider, Provider::Muse);
    assert_eq!(default.command.as_deref(), Some(Path::new("muse")));
    assert_eq!(default.muse_mode.as_deref(), Some("denyUnmatched"));
    assert_eq!(default.model.as_deref(), Some("meta/fixture"));
    assert_eq!(default.args, ["--owner-wrapper"]);
    let ask = launch(Some("promptUnmatched".into())).unwrap();
    assert_eq!(ask.muse_mode.as_deref(), Some("promptUnmatched"));
    assert_eq!(ask.args, ["--owner-wrapper", "--owner-mode-arg"]);
    assert!(launch(Some("invented".into())).is_err());
    assert!(launch(Some("allowAll".into())).is_err());
}

#[test]
fn rejects_unbounded_or_non_identifier_mode_icons() {
    for icon in [
        "".to_string(),
        "../Rocket".into(),
        "Shield Check".into(),
        "A".repeat(65),
    ] {
        let profile = serde_json::from_value(json!({
            "adapter":"muse","command":"muse",
            "modes":[{"id":"promptUnmatched","label":"Ask","icon":icon}]
        }))
        .unwrap();
        let config = CatalogConfig {
            profiles: [("muse".into(), profile)].into(),
            ..Default::default()
        };
        assert!(Catalog::new(config).is_err());
    }
}

#[test]
fn installation_uses_profile_search_path_without_executing_or_caching_the_binary() {
    let root = TempDir::new().unwrap();
    let bin = root.path().join("profile bin");
    fs::create_dir(&bin).unwrap();
    let mut settings = CatalogConfig::default();
    let mut profile = Profile::new(Adapter::Acp, "fixture-acp");
    profile.enabled = false;
    profile
        .env
        .insert("PATH".into(), bin.to_string_lossy().into_owned());
    settings.profiles.insert("fixture".into(), profile);
    let catalog = Catalog::new(settings).unwrap();
    let ctx = context(root.path());
    assert!(catalog.installed("unknown", &ctx).is_err());
    assert!(!catalog.installed("fixture", &ctx).unwrap());
    let exe = fixture(&bin, "fixture-acp", "raise RuntimeError('must not run')");
    assert!(catalog.installed("fixture", &ctx).unwrap());
    assert!(!catalog.enabled("fixture"));
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(!catalog.installed("fixture", &ctx).unwrap());
}

#[tokio::test]
async fn codex_flex_follows_the_server_version_and_keeps_advertised_names() {
    let root = TempDir::new().unwrap();
    fixture(
        root.path(),
        "codex",
        r#"
import json, sys, os
def reply(result):
    request = json.loads(sys.stdin.readline())
    print(json.dumps({"id": request["id"], "result": result}), flush=True)
reply({"userAgent": os.environ["FIXTURE_SERVER"]})
assert json.loads(sys.stdin.readline())["method"] == "initialized"
reply({"data": [
    {"id":"plain"},
    {"id":"fast","serviceTiers":[{"id":"priority","name":"Fast","description":"Fast"}]},
    {"id":"custom","serviceTiers":[{"id":"flex","name":"Economy","description":"Custom"}]},
]})
reply({"data":[]})
"#,
    );
    for (server, implicit) in [
        ("unknown", false),
        ("codex/0.155.9", false),
        ("codex/0.156.0 (Linux)", true),
        ("codex/1.0.0", true),
    ] {
        let mut ctx = context(root.path());
        ctx.env.insert("FIXTURE_SERVER".into(), server.into());
        let catalog = Catalog::new(CatalogConfig::default()).unwrap();
        let snapshot = catalog.refresh(&ctx, "speed").await;
        let entry = snapshot
            .entries
            .iter()
            .find(|e| e.provider == "codex")
            .unwrap();
        assert_eq!(entry.status, Status::Ready);
        let labels = |id: &str| {
            entry
                .models
                .iter()
                .find(|m| m.id == id)
                .unwrap()
                .native_controls()
                .tiers
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(labels("custom"), ["Economy"]);
        if implicit {
            assert_eq!(labels("plain"), ["Flex"]);
            assert_eq!(labels("fast"), ["Flex", "Fast"]);
        } else {
            assert!(labels("plain").is_empty());
            assert_eq!(labels("fast"), ["Fast"]);
        }
    }
}

#[tokio::test]
async fn codex_app_server_discovers_models_and_preserves_last_good_after_timeout() {
    let root = TempDir::new().unwrap();
    fixture(
        root.path(),
        "codex",
        r#"
import json, os, pathlib, sys, time
assert sys.argv[1:] == ["app-server"]
assert os.environ.get("PILSNER_FIXTURE_SCOPE") == "explicit"
p=pathlib.Path("probe-count")
with p.open("a") as f: f.write("probe\n")
init=json.loads(sys.stdin.readline())
assert init["method"]=="initialize"
print(json.dumps({"id":init["id"],"result":{"userAgent":"pilsner-fixture"}}),flush=True)
assert json.loads(sys.stdin.readline())["method"]=="initialized"
request=json.loads(sys.stdin.readline())
assert request["method"]=="model/list" and request["params"]=={}
if pathlib.Path("slow").exists(): time.sleep(30)
print(json.dumps({"method":"notification/example","params":{}}),flush=True)
print(json.dumps({"id":request["id"],"result":{"data":[{"id":"gpt-fixture","displayName":"Fixture model","isDefault":True,"supportedReasoningEfforts":[{"reasoningEffort":"low","description":"Fast evaluation"}],"defaultReasoningEffort":"low"}],"nextCursor":"next"}}),flush=True)
request=json.loads(sys.stdin.readline())
assert request["method"]=="model/list" and request["params"]["cursor"]=="next"
print(json.dumps({"id":request["id"],"result":{"data":[{"id":"next-fixture","contextWindow":12345}],"nextCursor":None}}),flush=True)
assert not sys.stdin.readline()
"#,
    );
    let mut context = context(root.path());
    context
        .env
        .insert("PILSNER_FIXTURE_SCOPE".into(), "explicit".into());
    let catalog = Catalog::new(CatalogConfig::default()).unwrap();
    let codex = |snapshot: pilsner_catalog::ProviderSnapshot| {
        snapshot
            .entries
            .into_iter()
            .find(|e| e.provider == "codex")
            .unwrap()
    };
    assert_eq!(
        codex(catalog.snapshot(&context, "before")).status,
        Status::Loading
    );
    let snapshot = catalog.refresh(&context, "after").await;
    let wire = snapshot.message();
    assert_eq!(wire["type"], "get_providers_snapshot_response");
    assert_eq!(wire["payload"]["requestId"], "after");
    let entry = codex(snapshot);
    assert_eq!(entry.status, Status::Ready);
    assert_eq!(entry.models[0].id, "gpt-fixture");
    assert_eq!(entry.models[0].thinking_options[0].id, "low");
    assert_eq!(entry.models[1].context_window_max_tokens, Some(12345));
    let fetched = entry.fetched_at;
    let _ = catalog.refresh(&context, "cached").await;
    assert_eq!(
        fs::read_to_string(root.path().join("probe-count")).unwrap(),
        "probe\n"
    );
    fs::write(root.path().join("slow"), "").unwrap();
    context.max_age = Duration::ZERO;
    context.timeout = Duration::from_millis(200);
    let entry = codex(catalog.refresh(&context, "fallback").await);
    assert_eq!(entry.status, Status::Ready);
    assert_eq!(
        entry.error.unwrap(),
        format!("Timed out refreshing {} after 200ms", entry.label)
    );
    assert_eq!(entry.fetched_at, fetched);
    assert_eq!(entry.models.len(), 2);
}

#[tokio::test]
async fn native_acp_and_pi_probes_read_only_catalog_methods() {
    let root = TempDir::new().unwrap();
    let acp = fixture(
        root.path(),
        "fake-acp",
        r#"
import json, sys, os
assert sys.argv[1:]==["acp"]
init=json.loads(sys.stdin.readline())
assert init["method"]=="initialize"
print(json.dumps({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),flush=True)
request=json.loads(sys.stdin.readline())
assert request["method"]=="session/new" and request["params"]=={"cwd":os.getcwd(),"mcpServers":[]}
print(json.dumps({"jsonrpc":"2.0","id":request["id"],"result":{"sessionId":"synthetic","configOptions":[{"type":"select","category":"model","currentValue":"fixture","options":[{"name":"Group","options":[{"value":"fixture","name":"Fixture ACP"}]}]},{"type":"select","category":"mode","currentValue":"plan","options":[{"value":"plan","name":"Plan"}]},{"id":"toggle","type":"select","category":"thought_level","currentValue":"false","options":[{"value":"false"},{"value":"true"}]},{"id":"effort","type":"select","category":"thought_level","currentValue":"low","options":[{"name":"Effort","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]}]}}),flush=True)
assert not sys.stdin.readline()
"#,
    );
    fixture(
        root.path(),
        "pi",
        r#"
import json, sys
assert sys.argv[1:]==["--mode","rpc","--no-session"]
request=json.loads(sys.stdin.readline())
assert request["type"]=="get_available_models"
print(json.dumps({"id":request["id"],"type":"response","command":"get_available_models","success":True,"data":{"models":[{"id":"llm","provider":"fixture","name":"Pi fixture","contextWindow":1000}]}}),flush=True)
assert not sys.stdin.readline()
"#,
    );
    let mut settings = CatalogConfig::default();
    let mut profile = Profile::new(Adapter::Acp, acp);
    profile.probe = true;
    profile.args.push("acp".into());
    settings.profiles.insert("fixture-acp".into(), profile);
    let catalog = Catalog::new(settings).unwrap();
    let data = catalog.refresh(&context(root.path()), "r").await;
    let acp = data
        .entries
        .iter()
        .find(|e| e.provider == "fixture-acp")
        .unwrap();
    assert_eq!(acp.status, Status::Ready, "{:?}", acp.error);
    assert_eq!(acp.models[0].id, "fixture");
    assert!(acp.models[0].is_default);
    assert_eq!(acp.modes[0].id, "plan");
    assert_eq!(acp.default_mode_id.as_deref(), Some("plan"));
    assert_eq!(
        acp.models[0]
            .thinking_options
            .iter()
            .map(|option| option.id.as_str())
            .collect::<Vec<_>>(),
        ["low", "high"]
    );
    assert_eq!(
        acp.models[0].default_thinking_option_id.as_deref(),
        Some("low")
    );
    let pi = data.entries.iter().find(|e| e.provider == "pi").unwrap();
    assert_eq!(pi.status, Status::Ready, "{:?}", pi.error);
    assert_eq!(pi.models[0].id, "fixture/llm");
}

#[tokio::test]
async fn configured_fx_discovers_models_instead_of_neighboring_controls() {
    let root = TempDir::new().unwrap();
    let binary = fixture(
        root.path(),
        "fx",
        r#"
import json, os, pathlib, sys
assert sys.argv[1:] == ["acp"]
pathlib.Path("fx-launched").touch()
def ask(method):
    req = json.loads(sys.stdin.readline())
    assert req["method"] == method
    return req
def reply(req, result):
    print(json.dumps({"jsonrpc":"2.0","id":req["id"],"result":result}), flush=True)
def select(id, current, values):
    return {"id":id,"category":"model","type":"select","currentValue":current,
            "options":[{"value":value,"name":value} for value in values]}
reply(ask("initialize"), {"protocolVersion":1})
req = ask("session/new")
assert req["params"] == {"cwd":os.getcwd(),"mcpServers":[]}
reply(req, {"sessionId":"fx-session","configOptions":[
    select("provider","gateway",["gateway","codex"]),
    select("model","fixture-small",["fixture-small","fixture-large"]),
    select("fast","false",["false","true"])]})
assert not sys.stdin.readline()
"#,
    );
    let ctx = context(root.path());
    let selected = ["fx".into()];
    let empty = Catalog::new(CatalogConfig::default()).unwrap();
    let snapshot = empty
        .refresh_selected(&ctx, "unconfigured", Some(&selected))
        .await;
    assert!(!snapshot.entries.iter().any(|entry| entry.provider == "fx"));
    assert!(!root.path().join("fx-launched").exists());

    let mut cfg = CatalogConfig::default();
    let mut profile = Profile::new(Adapter::Acp, binary);
    profile.probe = true;
    profile.args.push("acp".into());
    cfg.profiles.insert("fx".into(), profile);
    let catalog = Catalog::new(cfg).unwrap();
    let snapshot = catalog
        .refresh_selected(&ctx, "configured", Some(&selected))
        .await;
    let entry = snapshot
        .entries
        .iter()
        .find(|entry| entry.provider == "fx")
        .unwrap();
    assert_eq!(entry.status, Status::Ready, "{:?}", entry.error);
    assert_eq!(
        entry
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["fixture-small", "fixture-large"]
    );
    assert!(entry.models[0].is_default);
    assert!(root.path().join("fx-launched").exists());
}

#[tokio::test]
async fn custom_acp_probes_the_effective_environment_and_refreshes_after_binary_replacement() {
    let parent = TempDir::new().unwrap();
    let root = parent.path();
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let code = r#"
import json, os, pathlib, sys
assert sys.argv[1:]==['custom-args','probe-args']
assert os.environ['NO_BROWSER']=='true' and os.environ['FIXTURE']=='profile'
pathlib.Path('attempts').open('a').write('x')
def ask(method):
    m=json.loads(sys.stdin.readline())
    assert m['method']==method
    return m
def send(id,result):
    print(json.dumps({'jsonrpc':'2.0','id':id,'result':result}),flush=True)
init=ask('initialize')
send(init['id'],{'protocolVersion':1,'agentCapabilities':{'sessionCapabilities':{'close':{}}}})
new=ask('session/new')
assert new['params']=={'cwd':os.getcwd(),'mcpServers':[]}
send(new['id'],{'sessionId':'fixture','models':{'currentModelId':'good','availableModels':[
  {'modelId':'good','name':'Good','_meta':{'reasoningEfforts':[{'id':'old-low','value':'low','label':'Low'},{'id':'high','label':'High'}]}},
  {'modelId':'off','name':'Off','_meta':{'supportsReasoningEffort':False}}]},
  'configOptions':[{'type':'select','category':'thought_level','currentValue':'high','options':[{'value':'high','name':'High'}]},
                   {'type':'select','category':'mode','currentValue':'plan','options':[{'value':'plan','name':'Plan'}]}]})
close=ask('session/close')
assert close['params']=={'sessionId':'fixture'}
pathlib.Path('closed').touch()
send(close['id'],{})
"#;
    let binary = fixture(&bin, "fake-acp", code);
    let mut cfg = CatalogConfig::default();
    let mut profile = Profile::new(Adapter::Acp, "fake-acp");
    profile.probe = true;
    profile.args.push("custom-args".into());
    profile.probe_args.push("probe-args".into());
    profile
        .env
        .insert("PATH".into(), bin.to_string_lossy().into_owned());
    profile.env.insert("FIXTURE".into(), "profile".into());
    cfg.profiles.insert("custom".into(), profile);
    let catalog = Catalog::new(cfg).unwrap();
    let mut ctx = context(root);
    ctx.env.insert("FIXTURE".into(), "context".into());
    ctx.max_age = Duration::from_secs(60);
    let selected = [String::from("custom")];
    for request in ["first", "cached"] {
        let got = catalog
            .refresh_selected(&ctx, request, Some(&selected))
            .await;
        let entry = got
            .entries
            .iter()
            .find(|row| row.provider == "custom")
            .unwrap();
        assert_eq!(entry.status, Status::Ready, "{request}: {:?}", entry.error);
        assert_eq!(entry.models[0].id, "good");
        assert_eq!(
            entry.models[0].default_thinking_option_id.as_deref(),
            Some("high")
        );
        assert_eq!(entry.models[0].thinking_options[0].id, "low");
        assert!(entry.models[1].thinking_options.is_empty());
        assert_eq!(entry.default_mode_id.as_deref(), Some("plan"));
    }
    assert!(root.join("closed").exists());
    assert_eq!(fs::read_to_string(root.join("attempts")).unwrap(), "x");
    let replacement = fixture(&bin, "replacement", "raise SystemExit(1)\n");
    fs::rename(replacement, binary).unwrap();
    let got = catalog
        .refresh_selected(&ctx, "replaced", Some(&selected))
        .await;
    let entry = got
        .entries
        .iter()
        .find(|row| row.provider == "custom")
        .unwrap();
    assert_eq!(entry.status, Status::Ready);
    assert!(entry.error.is_some());
    assert_eq!(entry.models[0].id, "good");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn discovery_waits_for_a_busy_executable_without_repeating_a_started_probe() {
    let dir = TempDir::new().unwrap();
    let binary = fixture(
        dir.path(),
        "opencode",
        r#"
import pathlib
with pathlib.Path("launches").open("a") as log: log.write("x")
print("fixture/local")
"#,
    );
    let writer = fs::OpenOptions::new().append(true).open(&binary).unwrap();
    let catalog = Catalog::new(CatalogConfig::default()).unwrap();
    let ctx = context(dir.path());
    let selected = ["opencode".into()];
    let (found, ()) = tokio::join!(
        catalog.refresh_selected(&ctx, "busy", Some(&selected)),
        async {
            tokio::time::sleep(Duration::from_millis(12)).await;
            drop(writer);
        },
    );
    let row = found
        .entries
        .iter()
        .find(|row| row.provider == "opencode")
        .unwrap();
    assert_eq!(row.status, Status::Ready, "{:?}", row.error);
    assert_eq!(row.models[0].id, "fixture/local");
    assert_eq!(
        fs::read_to_string(dir.path().join("launches")).unwrap(),
        "x"
    );
}

#[tokio::test]
async fn opencode_discovers_model_variants_and_keeps_plain_inventory_compatible() {
    let dir = TempDir::new().unwrap();
    let command = fixture(
        dir.path(),
        "fixture-opencode",
        r#"
import json, os, pathlib, sys, time
assert os.environ["OPENCODE_MARKER"] == "profile"
args = sys.argv[1:]
assert args[:3] == ["wrapper", "inventory", "models"]
mode = pathlib.Path("fixture-mode").read_text()
if args[3:] == ["--verbose"]:
    if mode == "plain":
        raise SystemExit(2)
    if mode == "slow":
        time.sleep(30)
    if mode == "oversized":
        print("x" * (1024 * 1024))
        time.sleep(30)
    def model(id, variants, provider="fixture"):
        print(json.dumps({"providerID":provider,"id":id,"variants":variants}, indent=2))
    print("fixture/group/one")
    model("group/one", {"default":{},"custom-high":{"nested":["fake/model"]},"value":False})
    print("fixture/two")
    model("two", {"low":{}})
    print("other/two")
    model("two", {"custom-high":{}}, provider="fixture")
    print("fixture/plain")
    print("fixture/default-only")
    model("default-only", {"default":{}})
else:
    assert args[3:] == []
    print("fixture/plain")
    print("fixture/legacy")
"#,
    );
    let mut profile = Profile::new(Adapter::Opencode, command);
    profile.probe = true;
    profile.args.push("wrapper".into());
    profile.probe_args.push("inventory".into());
    profile
        .env
        .insert("OPENCODE_MARKER".into(), "profile".into());
    let mut config = CatalogConfig::default();
    config.profiles.insert("fixture".into(), profile);
    let catalog = Catalog::new(config).unwrap();
    let mut ctx = context(dir.path());
    ctx.max_age = Duration::ZERO;
    let selected = ["fixture".into()];
    for mode in ["verbose", "plain", "slow", "oversized"] {
        fs::write(dir.path().join("fixture-mode"), mode).unwrap();
        let snapshot = catalog.refresh_selected(&ctx, mode, Some(&selected)).await;
        let row = snapshot
            .entries
            .iter()
            .find(|e| e.provider == "fixture")
            .unwrap();
        assert_eq!(row.status, Status::Ready, "{mode}: {:?}", row.error);
        assert!(row.error.is_none(), "{mode}: {:?}", row.error);
        let ids: Vec<_> = row.models.iter().map(|m| m.id.as_str()).collect();
        if mode == "verbose" {
            assert_eq!(
                ids,
                [
                    "fixture/group/one",
                    "fixture/two",
                    "other/two",
                    "fixture/plain",
                    "fixture/default-only"
                ]
            );
            for (model, expected) in row.models[..2].iter().zip(["custom-high", "low"]) {
                let choices: Vec<_> = model
                    .thinking_options
                    .iter()
                    .map(|o| o.id.as_str())
                    .collect();
                assert_eq!(choices, ["default", expected]);
                assert_eq!(model.default_thinking_option_id.as_deref(), Some("default"));
            }
        } else {
            assert_eq!(ids, ["fixture/plain", "fixture/legacy"]);
        }
        let first_without_variants = if mode == "verbose" { 2 } else { 0 };
        for model in &row.models[first_without_variants..] {
            assert!(model.thinking_options.is_empty());
            assert!(model.default_thinking_option_id.is_none());
        }
    }
    let launch = catalog
        .launch(
            "fixture",
            dir.path(),
            "hello",
            &LaunchOptions {
                mode_id: Some("build".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(launch.args, ["wrapper", "--agent", "build"]);
    assert_eq!(
        launch.opencode_model_probe_args.unwrap(),
        ["wrapper", "inventory"]
    );
}

#[tokio::test]
async fn rejects_oversized_discovery_and_keeps_subprocesses_opt_in_for_profiles() {
    let root = TempDir::new().unwrap();
    let path = fixture(
        root.path(),
        "oversized",
        r#"
import json, pathlib, sys
pathlib.Path("started").touch()
assert json.loads(sys.stdin.readline())["method"]=="initialize"
sys.stdout.write("X"*300000)
sys.stdout.flush()
"#,
    );
    let mut config = CatalogConfig::default();
    let mut profile = Profile::new(Adapter::Acp, path);
    config.profiles.insert("private".into(), profile.clone());
    profile.probe = true;
    config.profiles.insert("oversized".into(), profile);
    let catalog = Catalog::new(config).unwrap();
    let context = context(root.path());
    assert!(fs::metadata(root.path().join("started")).is_err());
    let data = catalog.refresh(&context, "r").await;
    let oversized = data
        .entries
        .iter()
        .find(|e| e.provider == "oversized")
        .unwrap();
    assert_eq!(oversized.status, Status::Error);
    assert!(
        root.path().join("started").exists(),
        "{:?}",
        oversized.error
    );
    assert!(oversized.error.as_ref().unwrap().contains("byte limit"));
    let private = data
        .entries
        .iter()
        .find(|e| e.provider == "private")
        .unwrap();
    assert_eq!(private.status, Status::Ready);
    assert!(private.fetched_at.is_none());
}

#[test]
fn configuration_maps_a_named_profile_to_existing_launch_adapter() {
    let config: CatalogConfig = serde_json::from_value(json!({"profiles":{
        "cursor-acp":{"adapter":"acp","command":"cursor-agent","args":["acp"],
            "env":{"FIXTURE_TOKEN":"secret"}, "defaultModel":"fast", "defaultModeId":"plan",
            "models":[{"id":"fixture-1","label":"Fixture One","aliases":["fast"]}],
            "modes":[{"id":"plan","label":"Plan","args":["--mode","plan"]}]}
    }}))
    .unwrap();
    let catalog = Catalog::new(config).unwrap();
    let root = TempDir::new().unwrap();
    let req = catalog
        .launch(
            "cursor-acp",
            root.path(),
            "fixture",
            &LaunchOptions::default(),
        )
        .unwrap();
    assert_eq!(req.provider, Provider::Acp);
    assert_eq!(req.command, Some("cursor-agent".into()));
    assert_eq!(req.args, ["acp", "--mode", "plan"]);
    assert_eq!(req.model.as_deref(), Some("fixture-1"));
    assert_eq!(req.env["FIXTURE_TOKEN"], "secret");
    let output: Value = serde_json::to_value(catalog.snapshot(&context(root.path()), "s")).unwrap();
    assert!(!output.to_string().contains("secret"));
    let templates = acp_templates();
    assert!(
        templates
            .iter()
            .any(|t| t.id == "cursor" && t.command == ["cursor-agent", "acp"])
    );
    assert!(
        templates
            .iter()
            .any(|t| t.id == "copilot" && t.command == ["copilot", "--acp"])
    );
    assert!(
        templates
            .iter()
            .any(|t| t.id == "traecli" && t.command == ["traecli", "acp", "serve"])
    );
}
