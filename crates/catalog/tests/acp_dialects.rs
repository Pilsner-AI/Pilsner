#![cfg(unix)]

use pilsner_catalog::{
    Adapter, Catalog, CatalogConfig, DiscoveryContext, Profile, SlashCommandKind, Status,
};
use pilsner_providers::AcpDialect;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

fn profile(root: &Path, id: &str, dialect: AcpDialect, script: &str) -> Profile {
    let command = root.join(id);
    fs::write(&command, format!("#!/usr/bin/python3\n{script}")).unwrap();
    fs::set_permissions(&command, fs::Permissions::from_mode(0o700)).unwrap();
    let mut profile = Profile::new(Adapter::Acp, command);
    profile.acp_dialect = dialect;
    profile.probe = true;
    profile
}

#[tokio::test]
async fn goose_catalog_is_opt_in_and_preserves_namespaces_and_native_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let script = r#"
import json, pathlib, sys
def read(): return json.loads(sys.stdin.readline())
def send(request, **frame): print(json.dumps({'jsonrpc':'2.0','id':request['id'],**frame}), flush=True)
name = pathlib.Path(sys.argv[0]).name
pathlib.Path(name + '-started').touch()
init = read()
assert init['method'] == 'initialize'
send(init, result={'protocolVersion':1,'agentCapabilities':{'sessionCapabilities':{'close':{}}}})
start = read()
assert start['method'] == 'session/new'
send(start, result={'sessionId':'probe','models':{'currentModelId':'native/model',
    'availableModels':[{'modelId':'native/model','name':'Base'}]}})
if name == 'goose-alias':
    inventory = read()
    assert inventory['method'] == '_goose/unstable/providers/list' and inventory['params'] == {'providerIds':[]}
    mode = pathlib.Path('inventory-mode').read_text()
    entries = [
        {'providerId':'openrouter','providerName':'Router','configured':True,
         'models':[{'id':'anthropic/model','name':'Routed'}]},
        {'providerId':'local','providerName':'Local','configured':True,
         'models':[{'id':'model','name':'Local model'}]},
        {'providerId':'disabled','providerName':'Disabled','configured':False,
         'models':[{'id':'model','name':'Absent'}]},
    ]
    if mode == 'unavailable':
        send(inventory, error={'code':-32601,'message':'synthetic private error'})
    elif mode == 'malformed':
        send(inventory, result={'entries':[entries[0],{'configured':'yes'}]})
    elif mode == 'oversized':
        send(inventory, result={'entries':entries,'padding':'x' * 270000})
    elif mode == 'too-many':
        send(inventory, result={'entries':[entries[0]] * 513})
    elif mode == 'empty':
        send(inventory, result={'entries':[entries[2]]})
    else:
        send(inventory, result={'entries':entries})
        first, second = read(), read()
        for request,key in [(first,'GOOSE_PROVIDER'),(second,'GOOSE_MODEL')]:
            assert request['method'] == '_goose/unstable/config/read' and request['params'] == {'key':key}
        send(second, result={'value': 'anthropic/model' if mode == 'success' else 123})
        send(first, result={'value':'openrouter'})
close = read()
assert close['method'] == 'session/close' and close['params'] == {'sessionId':'probe'}
send(close, result={})
assert not sys.stdin.readline()
"#;
    let goose = profile(root, "goose-alias", AcpDialect::Goose, script);
    // Neither the executable name nor the configured ID confers a dialect.
    let generic = profile(root, "generic", AcpDialect::Standard, script);
    let mut disabled = profile(root, "no-probe", AcpDialect::Goose, script);
    disabled.probe = false;
    let catalog = Catalog::new(CatalogConfig {
        profiles: [
            ("custom-goose".into(), goose),
            ("goose".into(), generic),
            ("no-probe".into(), disabled),
        ]
        .into(),
        ..Default::default()
    })
    .unwrap();
    let mut ctx = DiscoveryContext::new(root, root.as_os_str());
    ctx.max_age = Duration::ZERO;
    fs::write(root.join("inventory-mode"), "success").unwrap();
    let selected = catalog
        .refresh_selected(&ctx, "selected", Some(&["custom-goose".into()]))
        .await;
    assert!(!root.join("generic-started").exists());
    assert!(!root.join("no-probe-started").exists());
    let row = selected
        .entries
        .iter()
        .find(|r| r.provider == "custom-goose")
        .unwrap();
    assert_eq!(row.status, Status::Ready);
    assert_eq!(
        row.models
            .iter()
            .map(|m| (m.provider.as_str(), m.id.as_str(), m.is_default))
            .collect::<Vec<_>>(),
        [
            ("custom-goose", "openrouter/anthropic/model", true),
            ("custom-goose", "local/model", false)
        ]
    );
    assert_eq!(row.models[0].description.as_deref(), Some("Router"));
    for mode in [
        "unavailable",
        "malformed",
        "oversized",
        "too-many",
        "empty",
        "missing-default",
    ] {
        fs::write(root.join("inventory-mode"), mode).unwrap();
        let selected = catalog.refresh(&ctx, mode).await;
        let custom = selected
            .entries
            .iter()
            .find(|r| r.provider == "custom-goose")
            .unwrap();
        let generic = selected
            .entries
            .iter()
            .find(|r| r.provider == "goose")
            .unwrap();
        assert_eq!(custom.status, Status::Ready, "{mode}: {:?}", custom.error);
        assert!(custom.error.is_none(), "{mode}");
        assert_eq!(generic.models[0].id, "native/model");
        assert!(generic.models[0].is_default);
        if mode == "missing-default" {
            assert_eq!(custom.models[0].id, "openrouter/anthropic/model");
            assert!(custom.models.iter().all(|model| !model.is_default));
        } else {
            assert_eq!(custom.models.len(), 1);
            assert_eq!(custom.models[0].id, "native/model");
            assert!(custom.models[0].is_default);
        }
    }
    assert!(root.join("generic-started").exists());
    assert!(!root.join("no-probe-started").exists());
}

#[tokio::test]
async fn hermes_prefers_approval_policy_and_leaves_generic_native_modes_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let script = r#"
import json, pathlib, sys
def read(): return json.loads(sys.stdin.readline())
def send(request, result): print(json.dumps({'jsonrpc':'2.0','id':request['id'],'result':result}),flush=True)
init = read()
assert init['method'] == 'initialize'
send(init, {'protocolVersion':1,'agentCapabilities':{'sessionCapabilities':{'close':{}}}})
start = read()
assert start['method'] == 'session/new'
settings = [{'type':'select','id':'different','category':'mode','currentValue':'general',
             'options':[{'value':'general'}]}]
if not pathlib.Path('legacy').exists():
    settings += [{'type':'select','id':'edit_approval_policy','category':'mode','currentValue':'ask',
        'options':[{'value':value} for value in ['ask','workspace_session','session','full-access']]}]
send(start, {'sessionId':'probe','configOptions':settings,'modes':{'currentModeId':'default',
    'availableModes':[{'id':value} for value in ['default','accept_edits','full-access']]}})
close = read()
assert close['method'] == 'session/close'
send(close, {})
assert not sys.stdin.readline()
"#;
    let catalog = Catalog::new(CatalogConfig {
        profiles: [
            (
                "custom-hermes".into(),
                profile(root, "hermes-alias", AcpDialect::Hermes, script),
            ),
            (
                "generic".into(),
                profile(root, "generic", AcpDialect::Standard, script),
            ),
        ]
        .into(),
        ..Default::default()
    })
    .unwrap();
    let mut ctx = DiscoveryContext::new(root, root.as_os_str());
    ctx.max_age = Duration::ZERO;
    for legacy in [false, true] {
        if legacy {
            fs::write(root.join("legacy"), "").unwrap();
        }
        let selected = catalog.refresh(&ctx, "modes").await;
        let modes = |provider| {
            selected
                .entries
                .iter()
                .find(|r| r.provider == provider)
                .unwrap()
        };
        let hermes = modes("custom-hermes");
        assert_eq!(hermes.status, Status::Ready);
        let ids = |entry: &pilsner_catalog::Entry| {
            entry.modes.iter().map(|m| m.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(
            ids(modes("generic")),
            ["default", "accept_edits", "full-access"]
        );
        if legacy {
            assert_eq!(ids(hermes), ["default", "accept_edits"]);
            assert_eq!(hermes.default_mode_id.as_deref(), Some("default"));
        } else {
            assert_eq!(ids(hermes), ["ask", "workspace_session", "session"]);
            assert_eq!(hermes.default_mode_id.as_deref(), Some("ask"));
        }
    }
}

#[tokio::test]
async fn antigravity_isolates_model_thinking_and_classifies_commands_for_its_dialect() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let script = r#"
import json, pathlib, sys, time
def read(): return json.loads(sys.stdin.readline())
def send(frame): print(json.dumps({'jsonrpc':'2.0', **frame}), flush=True)
def reply(request, result): send({'id':request['id'], 'result':result})
def config(model):
    thinking = {'a': ('high', ['low','high']), 'b': ('medium',['medium'])}
    out = [{'id':'model','type':'select','category':'model','currentValue':model,
            'options':[{'value':name} for name in ['a','b','none']]}]
    if model in thinking:
        default, values = thinking[model]
        out.append({'id':'thought_level','type':'select','category':'thought_level',
                    'currentValue':default,'options':[{'value':value} for value in values]})
    return {'configOptions':out}
def commands(session, names):
    send({'method':'session/update','params':{'sessionId':session,'update':{
        'sessionUpdate':'available_commands_update','availableCommands':[{'name':name} for name in names]}}})
init = read()
assert init['method'] == 'initialize'
reply(init, {'protocolVersion':1, 'agentCapabilities':{'sessionCapabilities':{'close':{}}}})
start = read()
assert start['method'] == 'session/new' and start['params']['mcpServers'] == []
command_probe = pathlib.Path('commands').exists()
if command_probe: commands('probe', [])
reply(start, {'sessionId':'probe', **config('a')})
if command_probe:
    time.sleep(.1)
    commands('other', ['wrong-session'])
    commands('probe', ['compact','teamwork','do-something','learn'])
seen = []
while True:
    req = read()
    assert req['params']['sessionId'] == 'probe'
    if req['method'] == 'session/close':
        reply(req, {})
        break
    assert not command_probe and req['method'] == 'session/set_config_option'
    assert req['params']['configId'] == 'model'
    selected = req['params']['value']
    seen.append(selected)
    reply(req, config('a' if pathlib.Path('bad-selection').exists() else selected))
if not command_probe:
    pathlib.Path(pathlib.Path(sys.argv[0]).name + '-selections').write_text(','.join(seen))
assert not sys.stdin.readline()
"#;
    let antigravity = profile(root, "agy", AcpDialect::Antigravity, script);
    let generic = profile(root, "generic", AcpDialect::Standard, script);
    let catalog = Catalog::new(CatalogConfig {
        profiles: [
            ("configured-agy".into(), antigravity),
            ("generic".into(), generic),
        ]
        .into(),
        ..Default::default()
    })
    .unwrap();
    let mut ctx = DiscoveryContext::new(root, root.as_os_str());
    ctx.max_age = Duration::ZERO;
    let select = |snapshot: pilsner_catalog::ProviderSnapshot, name: &str| {
        snapshot
            .entries
            .into_iter()
            .find(|row| row.provider == name)
            .unwrap()
    };
    let snapshot = catalog.refresh(&ctx, "catalog").await;
    let found = select(snapshot.clone(), "configured-agy");
    assert_eq!(found.status, Status::Ready, "{:?}", found.error);
    let thinking: Vec<_> = found
        .models
        .iter()
        .map(|m| {
            (
                m.id.as_str(),
                m.thinking_options
                    .iter()
                    .map(|option| option.id.as_str())
                    .collect::<Vec<_>>(),
                m.default_thinking_option_id.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        thinking,
        [
            ("a", vec!["low", "high"], Some("high")),
            ("b", vec!["medium"], Some("medium")),
            ("none", vec![], None)
        ]
    );
    assert_eq!(
        fs::read_to_string(root.join("agy-selections")).unwrap(),
        "b,none,a"
    );
    assert_eq!(
        fs::read_to_string(root.join("generic-selections")).unwrap(),
        ""
    );
    assert_eq!(
        select(snapshot, "generic").models[1]
            .default_thinking_option_id
            .as_deref(),
        Some("high")
    );

    fs::write(root.join("bad-selection"), "").unwrap();
    let failed = select(catalog.refresh(&ctx, "failed").await, "configured-agy");
    assert_eq!(failed.status, Status::Ready);
    assert_eq!(failed.models.len(), 3);
    assert!(failed.error.unwrap().contains("did not confirm"));
    assert_eq!(
        fs::read_to_string(root.join("agy-selections")).unwrap(),
        "b"
    );
    fs::write(root.join("commands"), "").unwrap();
    let commands = catalog.commands("configured-agy", &ctx).await.unwrap();
    let classified: Vec<_> = commands
        .iter()
        .map(|item| (item.name.as_str(), item.kind))
        .collect();
    assert_eq!(
        classified,
        [
            ("compact", SlashCommandKind::Command),
            ("teamwork", SlashCommandKind::Command),
            ("do-something", SlashCommandKind::Skill),
            ("learn", SlashCommandKind::Command)
        ]
    );
    assert!(catalog.commands("generic", &ctx).await.unwrap().is_empty());
}

#[tokio::test]
async fn hoplite_requires_owner_opt_in_and_separates_workspace_probe_cache() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut hoplite = profile(
        root,
        "hoplite",
        AcpDialect::Hoplite,
        r#"
import json, os, pathlib, sys, time
with pathlib.Path('starts').open('a') as log: log.write('start\n')
def read(): return json.loads(sys.stdin.readline())
def send(frame): print(json.dumps({'jsonrpc':'2.0', **frame}), flush=True)
init = read()
assert init['method'] == 'initialize'
send({'id':init['id'],'result':{'protocolVersion':1}})
start = read()
assert start['method'] == 'session/new' and start['params'] == {'cwd':os.getcwd(),'mcpServers':[]}
if pathlib.Path('fail').exists():
    send({'id':start['id'],'error':{'code':-32602,'message':'private-diagnostic'}})
else:
    send({'id':start['id'],'result':{'sessionId':'probe','models':{'availableModels':[{'modelId':'workspace-model'}]}}})
    if pathlib.Path('commands').exists():
        time.sleep(.1)
        send({'method':'session/update','params':{'sessionId':'probe','update':{
            'sessionUpdate':'available_commands_update','availableCommands':[{'name':'workspace-action'}]}}})
assert not sys.stdin.readline()
"#,
    );
    let home = DiscoveryContext::new(root, root.as_os_str());
    let mut workspace = home.clone();
    workspace.workspace_scoped = true;
    let marker = root.join("starts");
    let select = |snapshot: pilsner_catalog::ProviderSnapshot| {
        snapshot
            .entries
            .into_iter()
            .find(|row| row.provider == "configured-hoplite")
            .unwrap()
    };
    let make = |profile| {
        Catalog::new(CatalogConfig {
            profiles: [("configured-hoplite".into(), profile)].into(),
            ..Default::default()
        })
        .unwrap()
    };
    hoplite.probe = false;
    let opted_out = make(hoplite.clone());
    opted_out.refresh(&workspace, "opt-out").await;
    assert!(
        opted_out
            .commands("configured-hoplite", &workspace)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!marker.exists());

    hoplite.probe = true;
    let catalog = make(hoplite);
    let blocked = select(catalog.refresh(&home, "home").await);
    assert_eq!(blocked.status, Status::Unavailable);
    assert!(blocked.fetched_at.is_none() && blocked.error.unwrap().contains("known workspace"));
    assert!(
        catalog
            .commands("configured-hoplite", &home)
            .await
            .unwrap_err()
            .to_string()
            .contains("known workspace")
    );
    assert!(!marker.exists());
    let ready = select(catalog.refresh(&workspace, "workspace").await);
    assert_eq!(ready.status, Status::Ready);
    assert_eq!(ready.models[0].id, "workspace-model");
    fs::write(root.join("commands"), "").unwrap();
    assert_eq!(
        catalog
            .commands("configured-hoplite", &workspace)
            .await
            .unwrap()[0]
            .name,
        "workspace-action"
    );
    assert_eq!(
        select(catalog.snapshot(&home, "unscoped")).status,
        Status::Unavailable
    );
    assert!(catalog.commands("configured-hoplite", &home).await.is_err());
    assert_eq!(fs::read_to_string(marker).unwrap(), "start\nstart\n");

    fs::write(root.join("fail"), "").unwrap();
    workspace.max_age = Duration::ZERO;
    let stale = select(catalog.refresh(&workspace, "bad").await);
    assert_eq!(stale.status, Status::Ready);
    assert!(!stale.error.unwrap().contains("private-diagnostic"));
}
