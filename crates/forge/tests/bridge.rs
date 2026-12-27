#![cfg(unix)]

use pilsner_forge::{ForgeAccess, ForgeBridge, ForgeConfig};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const TOOL: &str = r#"
import json, pathlib, sys, os, urllib.parse
a=sys.argv[1:]
tool=pathlib.Path(sys.argv[0]).name
sha='abcdef0123456789abcdef0123456789abcdef01'
assert os.environ.get('FORGE_FIXTURE_CONTEXT')=='registered'
with open('calls','a') as f: f.write(tool+' '+' '.join(a)+'\n')
def emit(x): print(json.dumps(x))
if tool=='git':
    if a[0]=='config': print('git@github.com:owner/registered.git')
    elif a[0]=='branch': print('topic')
    elif a[0]=='rev-parse': print(sha)
    else: assert False,a
elif a[0]=='auth':
    assert a==['auth','status','--hostname','github.com']
elif a[0]=='pr':
    assert a[:6]==['pr','view','15','--repo','github.com/owner/registered','--json']
    emit({'number':15,'title':'Fixture PR','url':'https://github.com/owner/registered/pull/15','state':'OPEN','baseRefName':'main','headRefName':'topic','headRefOid':sha,'reviewDecision':'REVIEW_REQUIRED','statusCheckRollup':[{'name':'Fixture Check','status':'IN_PROGRESS'}]})
else:
    assert a[:4]==['api','--hostname','github.com','--method'],a
    method=a[4]
    resource=a[-1]
    if method=='PATCH':
        assert a[5:]==['--input','-','repos/owner/registered/pulls/15']
        assert json.load(sys.stdin) in ({'title':'fixture edit'},{'state':'closed'},{'state':'open'})
        emit({})
    elif resource.startswith('repos/owner/registered/pulls?'):
        emit([{'number':15,'title':'Fixture PR','html_url':'https://github.com/owner/registered/pull/15','state':'open','base':{'ref':'main'},'head':{'ref':'topic','sha':sha}}])
    elif resource=='repos/owner/registered/issues/15':
        emit({'number':15,'title':'Fixture PR','html_url':'https://github.com/owner/registered/pull/15','state':'open','pull_request':{}})
    elif resource=='repos/owner/registered/pulls/15':
        emit({'number':15,'html_url':'https://github.com/owner/registered/pull/15','base':{'ref':'main'},'head':{'ref':'topic'}})
    elif resource=='repos/owner/registered/issues/99':
        emit({'number':99,'title':'out of scope','html_url':'https://github.com/owner/foreign/pull/99','state':'open','pull_request':{}})
    elif resource.startswith('search/issues?'):
        query=urllib.parse.parse_qs(resource.split('?',1)[1])['q'][0]
        assert query=='repo:owner/registered is:pr "render crash"',query
        emit({'items':[
          {'number':15,'title':'render crash','html_url':'https://github.com/owner/registered/pull/15','state':'open','pull_request':{},'labels':[]},
          {'number':99,'title':'out of scope','html_url':'https://github.com/owner/foreign/pull/99','state':'open','pull_request':{},'labels':[]}]})
    elif resource=='repos/owner/registered/issues/15/comments?per_page=50':
        emit([{'id':100,'body':'fixture comment','created_at':'2026-01-01T01:00:00Z','user':{'login':'tester'}}])
    elif resource=='repos/owner/registered/pulls/15/reviews?per_page=50':
        emit([{'id':101,'body':'fixture review','state':'APPROVED','submitted_at':'2026-01-01T02:00:00Z','user':{'login':'reviewer'}}])
    elif resource=='repos/owner/registered/check-runs/42':
        emit({'id':42,'name':'Verification','status':'completed','conclusion':'failure','output':{'summary':'fixture check'}})
    elif resource=='repos/owner/registered/check-runs/42/annotations?per_page=50':
        emit([{'path':'src/example.rs','start_line':7,'message':'fixture message'}])
    else: assert False,a
"#;

fn tool(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::write(&path, format!("#!/usr/bin/python3\n{TOOL}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn service(root: &Path, network: bool, writes: bool) -> ForgeBridge {
    let configuration: ForgeConfig = serde_json::from_value(json!({
        "allowNetwork":network,"allowWrites":writes,
        "git":tool(root,"git"),"gh":tool(root,"gh"),
        "env":{"FORGE_FIXTURE_CONTEXT":"registered"}
    }))
    .unwrap();
    ForgeBridge::new(configuration).unwrap()
}

fn output(value: &Value, name: &str) -> Value {
    assert_eq!(value["type"], "session");
    assert_eq!(value["message"]["type"], name);
    value["message"]["payload"].clone()
}

#[tokio::test]
async fn complete_paseo_envelopes_route_only_the_registered_checkout() {
    let dir = TempDir::new().unwrap();
    let sut = service(dir.path(), true, false);
    let ask = |name: &str| json!({"type":name,"requestId":"r","cwd":"/unregistered/path"});
    let status = sut
        .handle_wire(dir.path(), &ask("checkout_pr_status_request"))
        .await
        .unwrap()
        .unwrap();
    let status = output(&status, "checkout_pr_status_response");
    assert_eq!(status["cwd"], json!(dir.path()));
    assert_eq!(status["status"]["number"], 15);
    assert_eq!(status["status"]["repoOwner"], "owner");
    assert_eq!(status["status"]["checksStatus"], "pending");
    assert_eq!(status["authState"], "authenticated");
    assert_eq!(status["requestId"], "r");

    for (kind, response, item_kind) in [
        (
            "forge.search.request",
            "forge.search.response",
            "change_request",
        ),
        ("github_search_request", "github_search_response", "pr"),
    ] {
        let mut msg = ask(kind);
        msg["query"] = json!("render crash");
        msg["kinds"] = json!(["github-pr"]);
        let result = sut.handle_wire(dir.path(), &msg).await.unwrap().unwrap();
        let result = output(&result, response);
        assert_eq!(result["items"].as_array().unwrap().len(), 1);
        assert_eq!(result["items"][0]["kind"], item_kind);
        assert_eq!(result["items"][0]["number"], 15);
        if kind == "github_search_request" {
            assert_eq!(result["featuresEnabled"], true);
        }
        msg["query"] = json!("15");
        let exact = sut.handle_wire(dir.path(), &msg).await.unwrap().unwrap();
        let exact = output(&exact, response);
        assert_eq!(exact["items"][0]["kind"], item_kind);
        assert_eq!(exact["items"][0]["baseRefName"], "main");
        assert_eq!(exact["items"][0]["headRefName"], "topic");
        msg["query"] = json!("99");
        let foreign = sut.handle_wire(dir.path(), &msg).await.unwrap().unwrap();
        assert_eq!(output(&foreign, response)["items"], json!([]));

        msg["query"] = json!("repo:untrusted/repo");
        let result = sut.handle_wire(dir.path(), &msg).await.unwrap().unwrap();
        assert!(output(&result, response)["error"].is_string());
    }

    let mut msg = ask("pull_request_timeline_request");
    msg["repoOwner"] = json!("owner");
    msg["repoName"] = json!("registered");
    msg["prNumber"] = json!(15);
    let result = sut.handle_wire(dir.path(), &msg).await.unwrap().unwrap();
    let result = output(&result, "pull_request_timeline_response");
    assert_eq!(result["items"][0]["body"], "fixture comment");
    assert_eq!(result["items"][1]["reviewState"], "approved");
    assert_eq!(result["items"][0]["createdAt"], 1767229200000_i64);
    msg["repoName"] = json!("other");
    let result = sut.handle_wire(dir.path(), &msg).await.unwrap().unwrap();
    assert_eq!(
        output(&result, "pull_request_timeline_response")["error"]["kind"],
        "forbidden"
    );

    let mut msg = ask("checkout.github.get_check_details.request");
    msg["checkRunId"] = json!(42);
    let result = sut.handle_wire(dir.path(), &msg).await.unwrap().unwrap();
    let result = output(&result, "checkout.github.get_check_details.response");
    assert_eq!(result["success"], true);
    assert_eq!(result["details"]["annotations"][0]["startLine"], 7);
    assert_eq!(result["details"]["checkRunId"], 42);
    let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
    assert!(!calls.contains("/unregistered"));
    assert!(!calls.contains("owner/foreign"));
    assert!(!calls.contains("untrusted"));
}

#[tokio::test]
async fn network_and_workspace_mutation_denials_spawn_no_tool() {
    let dir = TempDir::new().unwrap();
    let disabled = service(dir.path(), false, false);
    let response = disabled
        .handle_wire(
            dir.path(),
            &json!({"type":"checkout_pr_status_request","requestId":"r","cwd":dir.path()}),
        )
        .await
        .unwrap()
        .unwrap();
    let payload = output(&response, "checkout_pr_status_response");
    assert_eq!(payload["status"], Value::Null);
    assert_eq!(payload["githubFeaturesEnabled"], false);
    assert_eq!(payload["authState"], "no_remote");
    assert!(!dir.path().join("calls").exists());
    assert!(
        disabled
            .rpc(dir.path(), "forge.list", &json!({}), true)
            .await
            .is_err()
    );

    let enabled = service(dir.path(), true, true);
    assert_eq!(
        ForgeBridge::rpc_access("forge.edit"),
        Some(ForgeAccess::Write)
    );
    assert!(
        enabled
            .rpc(
                dir.path(),
                "forge.edit",
                &json!({"number":15,"title":"fixture edit"}),
                false
            )
            .await
            .is_err()
    );
    assert!(!dir.path().join("calls").exists());
    assert!(
        enabled
            .rpc(
                dir.path(),
                "forge.edit",
                &json!({"number":15,"title":"fixture edit","repo":"owner/elsewhere"}),
                true
            )
            .await
            .is_err()
    );
    let edited = enabled
        .rpc(
            dir.path(),
            "forge.edit",
            &json!({"number":15,"title":"fixture edit"}),
            true,
        )
        .await
        .unwrap();
    assert_eq!(edited["updated"], true);
    let found = enabled
        .rpc(dir.path(), "forge.current", &json!({}), false)
        .await
        .unwrap();
    assert_eq!(found["status"]["number"], 15);
    let list = enabled
        .rpc(
            dir.path(),
            "forge.list",
            &json!({"state":"open","limit":3}),
            false,
        )
        .await
        .unwrap();
    assert_eq!(list["items"][0]["number"], 15);
    let inspect = enabled
        .rpc(dir.path(), "forge.inspect", &json!({"number":15}), false)
        .await
        .unwrap();
    assert_eq!(inspect["checksStatus"], "pending");
    assert!(
        enabled
            .rpc(dir.path(), "forge.close", &json!({"number":15}), true)
            .await
            .is_ok()
    );
}

#[test]
fn configuration_cannot_implicitly_enable_credentials_or_relative_tools() {
    for configuration in [
        json!({"allowWrites":true}),
        json!({"git":"bin/git"}),
        json!({"timeoutMs":0}),
        json!({"unexpected":"setting"}),
    ] {
        assert!(
            serde_json::from_value::<ForgeConfig>(configuration)
                .ok()
                .and_then(|config| ForgeBridge::new(config).ok())
                .is_none()
        );
    }
}
