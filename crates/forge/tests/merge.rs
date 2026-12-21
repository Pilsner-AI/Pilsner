#![cfg(unix)]

use pilsner_forge::{ForgeBridge, ForgeConfig, MergeOutcomeUnknown};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use tempfile::TempDir;

const HEAD: &str = "abcdef0123456789abcdef0123456789abcdef01";
const TOOL: &str = r#"
import json, pathlib, sys
a = sys.argv[1:]
tool = pathlib.Path(sys.argv[0]).name
config = json.loads(pathlib.Path('fixture.json').read_text())
record = {'tool':tool, 'args':a}
if a[0] == 'api' and a[4] in ('POST','PUT'):
    record['input'] = json.load(sys.stdin)
with open('calls','a') as f: f.write(json.dumps(record)+'\n')
def emit(x): print(json.dumps(x))
if tool == 'git':
    if a == ['config','--local','--get-all','remote.origin.url']: print(config['origin'])
    elif a == ['branch','--show-current']: print(config['branch'])
    elif a == ['rev-parse','--verify','HEAD']: print(config['sha'])
    else: assert False,a
else:
    assert a[:4] == ['api','--hostname','github.com','--method'],a
    list_path = 'repos/Owner/repo/pulls?state=open&per_page=100&sort=updated&direction=desc'
    detail_path = 'repos/Owner/repo/pulls/15'
    if a[4:] == ['GET',list_path]: emit(config['list'])
    elif a[4:] == ['GET',detail_path]: emit(config['detail'])
    elif a[4:] == ['PUT','--input','-',detail_path+'/merge']:
        emit(config['reply'])
        sys.exit(config['exit'])
    elif a[4:] == ['POST','--input','-','graphql']:
        emit(config['reply'])
        sys.exit(config['exit'])
    else: assert False,a
"#;

struct Fixture {
    dir: TempDir,
    state: Value,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        for name in ["git", "gh"] {
            let tool = dir.path().join(name);
            fs::write(&tool, format!("#!/usr/bin/python3\n{TOOL}")).unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let pr = json!({
            "number":15, "node_id":"PR_synthetic", "state":"open",
            "base":{"ref":"main", "repo":{"id":42, "full_name":"owner/Repo"}},
            "head":{"ref":"feature/topic", "sha":HEAD},
            "body":"untrusted text must not enter the policy",
        });
        let state = json!({
            "origin":"https://synthetic-token@github.com/Owner/repo.git",
            "branch":"feature/topic",
            "sha":HEAD,
            "list":[pr],
            "detail":pr,
            "exit":0,
            "reply":{"merged":true,"sha":"1111111111111111111111111111111111111111"},
        });
        let result = Self { dir, state };
        result.save();
        result
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn save(&self) {
        fs::write(self.path().join("fixture.json"), self.state.to_string()).unwrap();
    }

    fn bridge(&self, network: bool, writes: bool) -> ForgeBridge {
        ForgeBridge::new(ForgeConfig {
            git: Some(self.path().join("git")),
            gh: Some(self.path().join("gh")),
            allow_network: network,
            allow_writes: writes,
            ..Default::default()
        })
        .unwrap()
    }

    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn writes(&self) -> Vec<Value> {
        self.calls()
            .into_iter()
            .filter(|call| call.get("input").is_some())
            .collect()
    }
}

fn direct(method: &str) -> Value {
    json!({
        "type":"checkout_pr_merge_request", "cwd":"/ignored/wire/path",
        "requestId":"direct-1", "mergeMethod":method,
    })
}

fn auto(kind: &str, enabled: bool, method: Option<&str>) -> Value {
    let mut request = json!({
        "type": kind, "cwd":"/ignored/wire/path",
        "requestId":"auto-1", "enabled":enabled,
    });
    if let Some(method) = method {
        request["mergeMethod"] = json!(method);
    }
    request
}

#[tokio::test]
async fn direct_mutations_use_checked_head_and_one_single_use_capability() {
    let fixture = Fixture::new();
    let service = fixture.bridge(true, true);
    for method in ["merge", "squash", "rebase"] {
        let cwd = fixture.path();
        let prepared = service.prepare_merge(cwd, &direct(method)).await.unwrap();
        assert_eq!(
            prepared.identity(),
            json!({
                "operation":"merge", "forge":"github", "host":"github.com",
                "repository":"owner/repo", "repositoryId":42,
                "baseRef":"main", "headRef":"feature/topic", "headSha":HEAD,
                "number":15, "nodeId":"PR_synthetic", "mergeMethod":method,
            })
        );
        let before = fixture.writes().len();
        let other_configuration = fixture.bridge(true, true);
        assert!(
            other_configuration
                .execute_merge(cwd, &prepared)
                .await
                .is_err()
        );
        assert!(
            service
                .execute_merge(&cwd.join("different"), &prepared)
                .await
                .is_err()
        );
        service.recheck_merge(cwd, &prepared).await.unwrap();
        assert_eq!(fixture.writes().len(), before);
        let before_calls = fixture.calls().len();
        service.clone().execute_merge(cwd, &prepared).await.unwrap();
        assert!(service.execute_merge(cwd, &prepared).await.is_err());
        let calls = fixture.calls();
        assert_eq!(
            calls.len(),
            before_calls + 1,
            "execute performs only the mutation"
        );
        assert_eq!(
            fixture.writes().last().unwrap()["input"],
            json!({"sha":HEAD,"merge_method":method})
        );
    }
    assert_eq!(fixture.writes().len(), 3);
}

#[tokio::test]
async fn both_auto_merge_names_use_immutable_node_id_and_enable_matches_the_head() {
    for (kind, enabled, method, field) in [
        (
            "checkout.forge.set_auto_merge.request",
            true,
            Some("squash"),
            "enablePullRequestAutoMerge",
        ),
        (
            "checkout.github.set_auto_merge.request",
            false,
            None,
            "disablePullRequestAutoMerge",
        ),
    ] {
        let mut fixture = Fixture::new();
        fixture.state["reply"] = json!({"data":{(field):{"pullRequest":{"id":"PR_synthetic"}}}});
        fixture.save();
        let service = fixture.bridge(true, true);
        let cwd = fixture.path();
        let prepared = service
            .prepare_merge(cwd, &auto(kind, enabled, method))
            .await
            .unwrap();
        assert_eq!(prepared.identity()["enabled"], enabled);
        assert_eq!(prepared.identity()["operation"], "setAutoMerge");
        service.execute_merge(cwd, &prepared).await.unwrap();
        let writes = fixture.writes();
        assert_eq!(writes.len(), 1);
        let body = &writes[0]["input"];
        let query = body["query"].as_str().unwrap();
        let expected_type = if enabled {
            "EnablePullRequestAutoMergeInput!"
        } else {
            "DisablePullRequestAutoMergeInput!"
        };
        assert!(query.contains(field) && query.contains(expected_type));
        assert!(!query.contains("PR_synthetic"));
        let variables = if enabled {
            json!({"input":{"pullRequestId":"PR_synthetic","expectedHeadOid":HEAD,"mergeMethod":"SQUASH"}})
        } else {
            json!({"input":{"pullRequestId":"PR_synthetic"}})
        };
        assert_eq!(body["variables"], variables);
    }
}

#[tokio::test]
async fn opt_ins_and_wire_validation_are_enforced_before_discovery() {
    let fixture = Fixture::new();
    let cwd = fixture.path();
    for (network, writes) in [(false, false), (true, false)] {
        let service = fixture.bridge(network, writes);
        assert!(!service.writes_enabled());
        assert!(service.prepare_merge(cwd, &direct("merge")).await.is_err());
    }
    let service = fixture.bridge(true, true);
    assert!(service.writes_enabled());
    let kind = "checkout.github.set_auto_merge.request";
    for request in [
        direct("auto"),
        json!({"type":"checkout_pr_merge_request","cwd":"/checkout","requestId":"r"}),
        json!({"type":"checkout_pr_merge_request","cwd":"/checkout","requestId":"r","mergeMethod":"merge","admin":true}),
        json!({"type":"checkout_pr_merge_request","cwd":"/checkout","requestId":"r","mergeMethod":"merge","repoOwner":"someone"}),
        json!({"type":"checkout_pr_merge_request","cwd":"relative","requestId":"r","mergeMethod":"merge"}),
        json!({"type":"checkout_pr_merge_request","cwd":"/checkout","requestId":"\u{0000}","mergeMethod":"merge"}),
        json!({"type":kind,"cwd":"/checkout","requestId":"r","enabled":"false"}),
        json!({"type":kind,"cwd":"/checkout","requestId":"r","enabled":false,"mergeMethod":null}),
        auto(kind, true, None),
        auto(kind, false, Some("merge")),
    ] {
        assert!(
            service.prepare_merge(cwd, &request).await.is_err(),
            "{request}"
        );
    }
    assert!(fixture.calls().is_empty());
}

#[tokio::test]
async fn rejects_ambiguous_wrong_or_changed_pull_requests_without_writing() {
    let mut fixture = Fixture::new();
    let service = fixture.bridge(true, true);
    let initial = fixture.state.clone();
    for (pointer, value) in [
        ("/origin", json!("ssh://git@gitlab.com/group/repo.git")),
        (
            "/origin",
            json!("git@github.com:Owner/repo.git\ngit@github.com:foreign/repo.git"),
        ),
        ("/branch", json!("")),
        ("/sha", json!("abcdef0")),
        (
            "/list/0/head/sha",
            json!("2222222222222222222222222222222222222222"),
        ),
        ("/list/0/head/ref", json!("some-other-branch")),
        ("/list", json!([initial["detail"], initial["detail"]])),
        ("/list", json!(vec![initial["detail"].clone(); 100])),
        ("/detail/number", json!(16)),
        ("/detail/node_id", json!("PR_other")),
        ("/detail/node_id", json!("with control\u{0000}")),
        ("/detail/head/ref", json!("another")),
        (
            "/detail/head/sha",
            json!("2222222222222222222222222222222222222222"),
        ),
        ("/detail/base/ref", json!("production")),
        ("/detail/base/repo/id", json!(72)),
        ("/detail/base/repo/full_name", json!("elsewhere/repo")),
        ("/detail/state", json!("closed")),
    ] {
        fixture.state = initial.clone();
        *fixture.state.pointer_mut(pointer).unwrap() = value;
        fixture.save();
        assert!(
            service
                .prepare_merge(fixture.path(), &direct("merge"))
                .await
                .is_err(),
            "{pointer}"
        );
    }
    assert!(fixture.writes().is_empty());
    fixture.state = initial.clone();
    fixture.save();
    let prepared = service
        .prepare_merge(fixture.path(), &direct("merge"))
        .await
        .unwrap();
    for (pointer, value) in [
        ("/sha", json!("2222222222222222222222222222222222222222")),
        ("/origin", json!("git@github.com:elsewhere/foreign.git")),
        ("/detail/base/ref", json!("production")),
        ("/detail/node_id", json!("PR_other")),
    ] {
        fixture.state = initial.clone();
        *fixture.state.pointer_mut(pointer).unwrap() = value;
        fixture.save();
        assert!(
            service
                .recheck_merge(fixture.path(), &prepared)
                .await
                .is_err()
        );
    }
    assert!(fixture.writes().is_empty());
}

#[tokio::test]
async fn ambiguous_or_refused_mutations_never_repeat_the_command() {
    let mut fixture = Fixture::new();
    let service = fixture.bridge(true, true);
    for (code, reply, unknown) in [
        (
            0,
            json!({"merged":false,"message":"synthetic sensitive text"}),
            false,
        ),
        (1, json!({"message":"synthetic sensitive text"}), true),
        (0, json!({"merged":true}), true),
        (0, json!({"unexpected":"synthetic sensitive text"}), true),
    ] {
        fixture.state["exit"] = json!(code);
        fixture.state["reply"] = reply;
        fixture.save();
        let cwd = fixture.path();
        let prepared = service.prepare_merge(cwd, &direct("merge")).await.unwrap();
        let before = fixture.writes().len();
        let error = service.execute_merge(cwd, &prepared).await.unwrap_err();
        assert_eq!(error.is::<MergeOutcomeUnknown>(), unknown);
        assert!(!error.to_string().contains("synthetic sensitive text"));
        assert!(service.execute_merge(cwd, &prepared).await.is_err());
        assert_eq!(fixture.writes().len(), before + 1);
    }

    fixture.state["exit"] = json!(0);
    for reply in [
        json!({"data":{"enablePullRequestAutoMerge":{"pullRequest":{"id":"PR_wrong"}}}}),
        json!({"errors":[{"message":"synthetic sensitive text"}],"data":{"enablePullRequestAutoMerge":{"pullRequest":{"id":"PR_synthetic"}}}}),
    ] {
        fixture.state["reply"] = reply;
        fixture.save();
        let cwd = fixture.path();
        let request = auto(
            "checkout.forge.set_auto_merge.request",
            true,
            Some("rebase"),
        );
        let prepared = service.prepare_merge(cwd, &request).await.unwrap();
        let before = fixture.writes().len();
        let error = service.execute_merge(cwd, &prepared).await.unwrap_err();
        assert!(error.is::<MergeOutcomeUnknown>());
        assert!(!error.to_string().contains("synthetic sensitive text"));
        assert_eq!(fixture.writes().len(), before + 1);
    }
}
