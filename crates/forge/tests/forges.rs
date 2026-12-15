#![cfg(unix)]
use pilsner_forge::{
    AuthState, CheckStatus, ChecksStatus, Forge, ForgeClient, GiteaWrite, Hosts, Mergeable,
    MetadataEdit, Repository, ReviewDecision, SafeAction, State, Tools,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;

const FIXTURE: &str = r#"
import json, pathlib, sys, os
tool=pathlib.Path(sys.argv[0]).name
a=sys.argv[1:]
sha='abcdef0123456789abcdef0123456789abcdef01'
call=' '.join(a)
with open('calls','a') as f: f.write(tool+' '+call+'\n')
assert os.environ.get('GH_PROMPT_DISABLED')=='1'
assert os.environ.get('GIT_TERMINAL_PROMPT')=='0'
assert os.environ.get('FIXTURE_ONLY')=='yes'
def emit(value): print(json.dumps(value))
def http(value,code=200):
    if pathlib.Path('stderr-http').exists():
        print('proxy notice',file=sys.stderr)
        print(f'HTTP/2 {code}',file=sys.stderr)
        print('',file=sys.stderr)
        emit(value)
    else:
        print(f'HTTP/2 {code}')
        print('Content-Type: application/json')
        print('')
        emit(value)
if pathlib.Path('timeout').exists():
    import time
    time.sleep(30)
if tool=='git':
    if a==['config','--local','--get','remote.origin.url']: print('git@ssh.github.com:fixture/demo.git')
    elif a==['branch','--show-current']: print('topic')
    elif a==['rev-parse','--verify','HEAD']: print(sha)
    else: assert False,a
elif tool=='gh':
    if a==['auth','status','--hostname','github.com']:
        if pathlib.Path('unauth').exists():
            print('Not logged in',file=sys.stderr); sys.exit(1)
    elif a[:3]==['api','--hostname','github.com']:
        if a[3:5]==['--method','GET']:
            assert a[5].startswith('repos/fixture/demo/pulls?state=open&per_page=')
            emit([{"number":9,"title":"Fixture","html_url":"https://github.com/fixture/demo/pull/9","state":"open","base":{"ref":"main"},"head":{"ref":"topic","sha":sha},"labels":[{"name":"bug"}]}])
        else:
            assert a[3:]==['--method','PATCH','--input','-','repos/fixture/demo/pulls/9']
            payload=json.load(sys.stdin)
            assert payload=={"body":"Includes --force and literal \"quotes\"","title":"--draft is a title"} or payload=={"state":"closed"}
            emit({})
    elif a[:6]==['pr','view','9','--repo','github.com/fixture/demo','--json']:
        assert 'statusCheckRollup' in a[6] and 'reviewDecision' in a[6]
        emit({"number":9,"title":"Fixture","url":"https://github.com/fixture/demo/pull/9","state":"OPEN","baseRefName":"main","headRefName":"topic","headRefOid":sha,"mergeable":"MERGEABLE","reviewDecision":"APPROVED","statusCheckRollup":[{"name":"tests","conclusion":"FAILURE","detailsUrl":"https://github.com/fixture/demo/actions","workflowName":"Verification"},{"context":"queued","state":"PENDING"}]})
    else: assert False,a
elif tool=='glab':
    slug='projects/team%2Fsub%2Ffixture'
    assert a[:4]==['api','--hostname','gitlab.example.test','--method']
    item={"iid":7,"title":"Test MR","description":"fixture body","web_url":"https://gitlab.example.test/team/sub/fixture/-/merge_requests/7","state":"opened","target_branch":"main","source_branch":"topic","sha":sha,"draft":True,"head_pipeline":{"id":5,"status":"running"}}
    if a[4]=='PUT':
        assert a[5:]==['--input','-',slug+'/merge_requests/7']
        assert json.load(sys.stdin)=={"state_event":"reopen"}; emit({})
    elif a[5].startswith(slug+'/merge_requests?'):
        assert 'state=opened' in a[5]; emit([item])
    elif a[5]==slug+'/merge_requests/7': emit(item)
    elif a[5]==slug+'/merge_requests/7/approvals':
        pathlib.Path('trace-approval').touch()
        emit({"approvals_required":2,"approvals_left":0})
    elif a[5]==slug+'/pipelines/5/jobs?per_page=100': emit([{"name":"verify","status":"success","stage":"test"}])
    else: assert False,a
elif tool=='tea':
    assert a[:4]==['api','--login','trusted','-i']
    path=a[4]
    if path=='user':
        http({"login":"fixture"},401 if pathlib.Path('unauth').exists() else 200)
    elif path=='repos/team/demo/pulls/5':
        if pathlib.Path('bad-http').exists(): http({"message":"rate limited"},429)
        else: http({"number":5,"title":"Test PR","html_url":"https://codeberg.org/team/demo/pulls/5","state":"open","base":{"ref":"main"},"head":{"ref":"topic","sha":sha},"mergeable":False})
    elif path=='repos/team/demo/pulls/5/reviews?limit=50':
        http([{"id":4,"state":"APPROVED","user":{"id":1}},{"id":8,"state":"REQUEST_CHANGES","user":{"id":1}}])
    elif path==f'repos/team/demo/commits/{sha}/statuses?limit=100':
        http([{"context":"CI","status":"pending","target_url":"javascript:invalid"}])
    else: assert False,a
elif tool=='curl':
    assert a[0]=='--disable' and '=https' in a and 'PATCH' in a
    assert a[-1]=='https://codeberg.org/api/v1/repos/team/demo/pulls/5'
    assert 'fixturetoken' not in call
    config=sys.stdin.read()
    assert 'Authorization: token fixturetoken' in config
    assert 'state' in config and 'open' in config
    print('{}\n'+('302' if pathlib.Path('redirect').exists() else '200'),end='')
else: assert False,tool
"#;

fn fixture(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::write(&path, format!("#!/usr/bin/python3\n{FIXTURE}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn client(root: &Path) -> ForgeClient {
    let mut hosts = Hosts::default();
    hosts
        .insert("lab-work", Forge::Gitlab, "gitlab.example.test")
        .unwrap();
    hosts
        .insert("forgejo.local", Forge::Forgejo, "forgejo.local")
        .unwrap();
    ForgeClient::new(
        Tools {
            git: Some(fixture(root, "git")),
            gh: Some(fixture(root, "gh")),
            glab: Some(fixture(root, "glab")),
            tea: Some(fixture(root, "tea")),
            curl: Some(fixture(root, "curl")),
            tea_logins: [("codeberg.org".into(), "trusted".into())].into(),
            gitea_write: [(
                "codeberg.org".into(),
                GiteaWrite {
                    token: "fixturetoken".into(),
                },
            )]
            .into(),
            env: [("FIXTURE_ONLY".into(), "yes".into())].into(),
        },
        hosts,
    )
}

#[test]
fn remote_parsing_does_not_guess_a_forge_from_lookalike_hosts() {
    let mut hosts = Hosts::default();
    hosts
        .insert("git-lab-alias", Forge::Gitlab, "git.example.test")
        .unwrap();
    let gitlab = Repository::parse("git@git-lab-alias:Group/Child/Repo.git", &hosts).unwrap();
    assert_eq!(gitlab.forge(), Forge::Gitlab);
    assert_eq!(gitlab.host(), "git.example.test");
    assert_eq!(gitlab.project_path(), "Group/Child/Repo");
    let gh = Repository::parse("ssh://git@ssh.github.com:443/a/b.git", &hosts).unwrap();
    assert_eq!(gh.host(), "github.com");
    for invalid in [
        "https://github.com.evil.test/a/b",
        "file:///tmp/repo",
        "../repo",
        "https://github.com/a/%2F..",
        "https://github.com/a/b?owner=other",
        "ssh://git@github.com/a/-other",
        "https://github.com/a/b/c",
    ] {
        assert!(Repository::parse(invalid, &hosts).is_err(), "{invalid}");
    }
}

#[tokio::test]
async fn github_discovers_local_head_reviews_checks_and_guarded_writes() {
    let dir = TempDir::new().unwrap();
    let client = client(dir.path());
    let repo = client.discover(dir.path()).await.unwrap().unwrap();
    assert_eq!(repo.host(), "github.com");
    assert_eq!(
        client.auth_state(&repo, dir.path()).await,
        AuthState::Authenticated
    );
    fs::write(dir.path().join("unauth"), "").unwrap();
    assert_eq!(
        client.auth_state(&repo, dir.path()).await,
        AuthState::Unauthenticated
    );
    let listed = client
        .list(&repo, dir.path(), State::Open, 10)
        .await
        .unwrap();
    assert_eq!(listed[0].labels, ["bug"]);
    let current = client.current(&repo, dir.path()).await.unwrap().unwrap();
    assert_eq!(current.number, 9);
    assert_eq!(current.review_decision, Some(ReviewDecision::Approved));
    assert_eq!(current.mergeable, Mergeable::Mergeable);
    assert_eq!(current.checks_status, ChecksStatus::Failure);
    assert_eq!(current.checks[1].status, CheckStatus::Pending);
    let update = MetadataEdit {
        title: Some("--draft is a title".into()),
        body: Some("Includes --force and literal \"quotes\"".into()),
    };
    assert!(client.edit(&repo, dir.path(), 9, &update).await.is_err());
    assert!(
        !fs::read_to_string(dir.path().join("calls"))
            .unwrap()
            .contains("--method PATCH")
    );
    let write = client.with_writes(true);
    write.edit(&repo, dir.path(), 9, &update).await.unwrap();
    write
        .act(&repo, dir.path(), 9, SafeAction::Close)
        .await
        .unwrap();
    let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
    assert!(!calls.contains("--draft"));
}

#[tokio::test]
async fn gitlab_reads_nested_project_approvals_and_jobs_and_reopens() {
    let dir = TempDir::new().unwrap();
    let client = client(dir.path()).with_writes(true);
    let repo = client
        .parse_remote("git@lab-work:team/sub/fixture.git")
        .unwrap();
    let list = client
        .list(&repo, dir.path(), State::Open, 15)
        .await
        .unwrap();
    assert_eq!(list[0].body.as_deref(), Some("fixture body"));
    let item = client.inspect(&repo, dir.path(), 7).await.unwrap();
    assert!(item.is_draft);
    assert_eq!(item.review_decision, Some(ReviewDecision::Approved));
    assert_eq!(item.checks_status, ChecksStatus::Success);
    assert_eq!(item.checks[0].workflow.as_deref(), Some("test"));
    client
        .act(&repo, dir.path(), 7, SafeAction::Reopen)
        .await
        .unwrap();
}

#[tokio::test]
async fn tea_requires_http_success_and_write_token_stays_off_argv() {
    let dir = TempDir::new().unwrap();
    let client = client(dir.path()).with_writes(true);
    let repo = client
        .parse_remote("https://codeberg.org/team/demo.git")
        .unwrap();
    fs::write(dir.path().join("stderr-http"), "").unwrap();
    assert_eq!(
        client.auth_state(&repo, dir.path()).await,
        AuthState::Authenticated
    );
    let item = client.inspect(&repo, dir.path(), 5).await.unwrap();
    assert_eq!(item.mergeable, Mergeable::Conflicting);
    assert_eq!(item.review_decision, Some(ReviewDecision::ChangesRequested));
    assert_eq!(item.checks_status, ChecksStatus::Pending);
    assert_eq!(item.checks[0].url, None);
    client
        .act(&repo, dir.path(), 5, SafeAction::Reopen)
        .await
        .unwrap();
    fs::write(dir.path().join("redirect"), "").unwrap();
    assert!(
        client
            .act(&repo, dir.path(), 5, SafeAction::Reopen)
            .await
            .is_err()
    );
    fs::write(dir.path().join("bad-http"), "").unwrap();
    assert!(
        client
            .inspect(&repo, dir.path(), 5)
            .await
            .unwrap_err()
            .to_string()
            .contains("429")
    );
    assert!(
        !fs::read_to_string(dir.path().join("calls"))
            .unwrap()
            .contains("fixturetoken")
    );
}

#[tokio::test]
async fn stalled_tool_times_out_without_using_real_installations() {
    let dir = TempDir::new().unwrap();
    let client = client(dir.path()).with_timeout(Duration::from_millis(200));
    let repo = client
        .parse_remote("https://github.com/fixture/demo")
        .unwrap();
    fs::write(dir.path().join("timeout"), "").unwrap();
    assert!(
        client
            .inspect(&repo, dir.path(), 9)
            .await
            .unwrap_err()
            .to_string()
            .contains("timed out")
    );
}
