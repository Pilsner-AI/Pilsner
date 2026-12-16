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
