#![cfg(unix)]

use pilsner_forge::{CreateOutcomeUnknown, ForgeBridge, ForgeConfig};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use tempfile::TempDir;

const HEAD: &str = "1234567890abcdef1234567890abcdef12345678";
const BASE: &str = "9876543210abcdef9876543210abcdef98765432";
const OTHER: &str = "2222222222222222222222222222222222222222";

const TOOL: &str = r#"
import json, pathlib, sys, urllib.parse
argv = sys.argv[1:]
tool = pathlib.Path(sys.argv[0]).name
state = json.loads(pathlib.Path('state.json').read_text())
record = {'tool':tool, 'argv':argv}
if tool == 'gh' and argv[4] == 'POST':
    record['payload'] = json.load(sys.stdin)
with open('calls','a') as f: f.write(json.dumps(record)+'\n')
def emit(x): print(json.dumps(x))
if tool == 'git':
    if argv == ['config','--local','--get-all','remote.origin.url']: print(state['origin'])
    elif argv == ['branch','--show-current']: print(state['branch'])
    elif argv == ['rev-parse','--verify','HEAD']: print(state['head'])
    else: assert False,argv
else:
    assert argv[:4] == ['api','--hostname','github.com','--method'],argv
    if argv[4:] == ['GET','repos/Fixture/Repo']: emit(state['repo'])
    elif argv[4]=='GET' and argv[5].startswith('repos/Fixture/Repo/branches/'):
        name = urllib.parse.unquote(argv[5].split('/branches/')[1])
        if name not in state['branches']:
            print('fixture sensitive diagnostic', file=sys.stderr)
            sys.exit(1)
        emit(state['branches'][name])
    elif argv[4:] == ['POST','--input','-','repos/Fixture/Repo/pulls']:
        if state['response'] is not None:
            emit(state['response'])
        else:
            payload = record['payload']
            def ref(key):
                branch = state['branches'][payload[key]]
                return {'ref':branch['name'],'sha':branch['commit']['sha'],'repo':state['repo']}
            emit({'number':13,'html_url':'https://github.com/fixture/Repo/pull/13',
                  'state':'open','head':ref('head'),'base':ref('base')})
        print('fixture sensitive diagnostic', file=sys.stderr)
        sys.exit(state['exit'])
    else: assert False,argv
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
        let state = json!({
            "origin":"https://synthetic-secret@github.com/Fixture/Repo.git",
            "branch":"feature/topic+test",
            "head":HEAD,
            "repo":{"id":42,"full_name":"fixture/Repo","default_branch":"main"},
            "branches":{
                "feature/topic+test":{"name":"feature/topic+test","commit":{"sha":HEAD}},
                "main":{"name":"main","commit":{"sha":BASE}},
                "managed":{"name":"managed","commit":{"sha":BASE}},
                "release/42":{"name":"release/42","commit":{"sha":BASE}},
            },
            "response":null,
            "exit":0,
        });
        let fixture = Self { dir, state };
        fixture.save();
        fixture
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn save(&self) {
        fs::write(self.path().join("state.json"), self.state.to_string()).unwrap();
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

    fn posts(&self) -> Vec<Value> {
        self.calls()
            .into_iter()
            .filter_map(|call| call.get("payload").cloned())
            .collect()
    }
}

fn request() -> Value {
    json!({
        "type":"checkout_pr_create_request",
        "cwd":"/ignored/wire/cwd",
        "requestId":"create-1",
    })
}

#[tokio::test]
async fn exact_head_base_and_payload_are_checked_for_each_base_source() {
    let fixture = Fixture::new();
    let bridge = fixture.bridge(true, true);
    let cwd = fixture.path();
    for (explicit, managed, selected) in [
        (None, None, "main"),
        (None, Some("refs/remotes/origin/managed"), "managed"),
        (
            Some("refs/heads/release/42"),
            Some("refs/heads/managed"),
            "release/42",
        ),
    ] {
        let mut input = request();
        if let Some(reference) = explicit {
            input["baseRef"] = json!(reference);
            input["title"] = json!("  a title  ");
            input["body"] = json!(" body\n\nline ");
        }
        let prepared = bridge.prepare_create(cwd, &input, managed).await.unwrap();
        assert_eq!(
            prepared.identity(),
            json!({
                "operation":"create","forge":"github","host":"github.com",
                "repository":"fixture/repo","repositoryId":42,
                "headRef":"feature/topic+test","headSha":HEAD,
                "baseRef":selected,"baseSha":BASE,
            })
        );
        let posts_before = fixture.posts().len();
        assert!(
            fixture
                .bridge(true, true)
                .execute_create(cwd, &prepared)
                .await
                .is_err()
        );
        assert!(
            bridge
                .execute_create(&cwd.join("other"), &prepared)
                .await
                .is_err()
        );
        bridge.recheck_create(cwd, &prepared).await.unwrap();
        assert_eq!(fixture.posts().len(), posts_before);
        let before = fixture.calls().len();
        let created = bridge.clone().execute_create(cwd, &prepared).await.unwrap();
        assert_eq!(created.number, 13);
        assert_eq!(created.url, "https://github.com/fixture/Repo/pull/13");
        assert!(bridge.execute_create(cwd, &prepared).await.is_err());
        assert_eq!(fixture.calls().len(), before + 1);
        let (title, body) = if explicit.is_some() {
            ("a title", " body\n\nline ")
        } else {
            ("feature/topic+test", "")
        };
        assert_eq!(
            fixture.posts().last().unwrap(),
            &json!({
                "head":"feature/topic+test","base":selected,"title":title,"body":body,
            })
        );
    }
    assert!(
        fixture
            .calls()
            .iter()
            .any(|call| call["argv"][5] == "repos/Fixture/Repo/branches/feature%2Ftopic%2Btest")
    );
    assert!(
        fixture
            .calls()
            .iter()
            .any(|call| call["argv"][5] == "repos/Fixture/Repo/branches/release%2F42")
    );
    assert_eq!(fixture.posts().len(), 3);
}

#[tokio::test]
async fn denied_or_malformed_requests_never_spawn_tools() {
    let fixture = Fixture::new();
    let cwd = fixture.path();
    for (network, writes) in [(true, false), (false, false)] {
        let bridge = fixture.bridge(network, writes);
        assert!(bridge.prepare_create(cwd, &request(), None).await.is_err());
    }
    let bridge = fixture.bridge(true, true);
    for (field, value) in [
        ("title", json!(null)),
        ("title", json!("x".repeat(257))),
        ("title", json!("two\nlines")),
        ("body", json!("private\0body")),
        ("body", json!("x".repeat(32 * 1024 + 1))),
        ("cwd", json!("relative")),
        ("requestId", json!(" ")),
        ("baseRef", json!("origin/main")),
        ("baseRef", json!("refs/remotes/origin/HEAD")),
        ("baseRef", json!("refs/remotes/upstream/main")),
        ("baseRef", json!("refs/tags/main")),
        ("baseRef", json!("main~1")),
        ("baseRef", json!(HEAD)),
        ("head", json!("untrusted")),
        ("draft", json!(true)),
    ] {
        let mut input = request();
        input[field] = value;
        assert!(
            bridge.prepare_create(cwd, &input, None).await.is_err(),
            "{field}"
        );
    }
    assert!(
        bridge
            .prepare_create(cwd, &request(), Some("refs/remotes/upstream/main"))
            .await
            .is_err()
    );
    assert!(fixture.calls().is_empty());
}

#[tokio::test]
async fn requires_an_already_pushed_head_and_existing_base_in_own_repository() {
    let mut fixture = Fixture::new();
    let initial = fixture.state.clone();
    let bridge = fixture.bridge(true, true);
    for (path, value) in [
        ("/origin", json!("git@gitlab.com:Fixture/Repo.git")),
        (
            "/origin",
            json!("git@github.com:Fixture/Repo.git\nhttps://github.com/other/repo"),
        ),
        ("/branch", json!("")),
        ("/head", json!(OTHER)),
        ("/repo/full_name", json!("another/Repo")),
        ("/repo/id", json!(0)),
        ("/repo/default_branch", json!("feature/topic+test")),
        ("/repo/default_branch", json!("missing")),
        ("/branches/feature~1topic+test/name", json!("unexpected")),
        ("/branches/feature~1topic+test/commit/sha", json!(OTHER)),
        ("/branches/main/commit/sha", json!("invalid")),
    ] {
        fixture.state = initial.clone();
        *fixture.state.pointer_mut(path).unwrap() = value;
        fixture.save();
        let result = bridge
            .prepare_create(fixture.path(), &request(), None)
            .await;
        let error = result.err().unwrap_or_else(|| panic!("{path} should fail"));
        assert!(!format!("{error:#}").contains("fixture sensitive diagnostic"));
    }
    fixture.state = initial;
    fixture.state["branches"]
        .as_object_mut()
        .unwrap()
        .remove("feature/topic+test");
    fixture.save();
    let error = bridge
        .prepare_create(fixture.path(), &request(), None)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("push it explicitly"));
    assert!(fixture.posts().is_empty());
}

#[tokio::test]
async fn recheck_detects_changes_without_mutating_and_post_failure_is_never_retried() {
    let mut fixture = Fixture::new();
    let initial = fixture.state.clone();
    let bridge = fixture.bridge(true, true);
    let prepared = bridge
        .prepare_create(fixture.path(), &request(), None)
        .await
        .unwrap();
    for (path, value) in [
        ("/branch", json!("other")),
        ("/head", json!(OTHER)),
        ("/repo/id", json!(101)),
        ("/repo/default_branch", json!("managed")),
        ("/branches/main/commit/sha", json!(OTHER)),
    ] {
        fixture.state = initial.clone();
        *fixture.state.pointer_mut(path).unwrap() = value;
        fixture.save();
        assert!(
            bridge
                .recheck_create(fixture.path(), &prepared)
                .await
                .is_err(),
            "{path}"
        );
    }
    assert!(fixture.posts().is_empty());

    let repo = &initial["repo"];
    let response = json!({
        "number":13,"html_url":"https://github.com/fixture/Repo/pull/13","state":"open",
        "head":{"ref":"feature/topic+test","sha":HEAD,"repo":repo},
        "base":{"ref":"main","sha":BASE,"repo":repo},
    });
    for (path, value) in [
        ("/exit", json!(1)),
        ("/response/number", json!(0)),
        (
            "/response/html_url",
            json!("https://github.com/fixture/Repo/pull/13?secret=unsafe"),
        ),
        (
            "/response/html_url",
            json!("https://github.com/other/Repo/pull/13"),
        ),
        ("/response/head/repo/id", json!(99)),
        ("/response/head/sha", json!(OTHER)),
        ("/response/base/ref", json!("production")),
        ("/response/base/sha", json!(OTHER)),
        ("/response/state", json!("closed")),
    ] {
        fixture.state = initial.clone();
        fixture.state["response"] = response.clone();
        *fixture.state.pointer_mut(path).unwrap() = value;
        fixture.save();
        let cwd = fixture.path();
        let prepared = bridge.prepare_create(cwd, &request(), None).await.unwrap();
        let before = fixture.posts().len();
        let error = bridge.execute_create(cwd, &prepared).await.unwrap_err();
        assert!(error.is::<CreateOutcomeUnknown>(), "{path}");
        assert!(!format!("{error:#}").contains("fixture sensitive diagnostic"));
        assert!(bridge.execute_create(cwd, &prepared).await.is_err());
        assert_eq!(fixture.posts().len(), before + 1);
    }
}
