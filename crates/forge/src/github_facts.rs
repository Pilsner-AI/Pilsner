//! Read GitHub merge settings for the exact pull request shown in checkout status.
use crate::{ChangeRequest, Forge, ForgeClient, Repository, parse, strings};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

const QUERY: &str = r#"
query PullRequestStatusFacts($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    nameWithOwner
    autoMergeAllowed
    mergeCommitAllowed
    squashMergeAllowed
    rebaseMergeAllowed
    viewerDefaultMergeMethod
    pullRequest(number: $number) {
      number
      baseRefName
      headRefName
      headRefOid
      mergeStateStatus
      autoMergeRequest { enabledAt mergeMethod enabledBy { login } }
      viewerCanEnableAutoMerge
      viewerCanDisableAutoMerge
      viewerCanMergeAsAdmin
      viewerCanUpdateBranch
      isMergeQueueEnabled
      isInMergeQueue
    }
  }
}
"#;

#[derive(Serialize)]
struct Request<'a> {
    query: &'static str,
    variables: Variables<'a>,
}

#[derive(Serialize)]
struct Variables<'a> {
    owner: &'a str,
    name: &'a str,
    number: i32,
}

impl ForgeClient {
    pub(crate) async fn github_merge_facts(
        &self,
        repo: &Repository,
        cwd: &Path,
        status: &ChangeRequest,
    ) -> Result<Value> {
        ensure!(
            repo.forge() == Forge::Github
                && status.forge == Forge::Github
                && status
                    .project_path
                    .eq_ignore_ascii_case(repo.project_path()),
            "expected GitHub checkout status"
        );
        let head = status
            .head_sha
            .as_deref()
            .filter(|head| parse::valid_sha(head))
            .context("missing change request HEAD")?;
        let number = i32::try_from(status.number)?;
        ensure!(number > 0, "expected positive change request number");
        let (owner, name) = repo
            .project_path()
            .split_once('/')
            .context("missing repository")?;
        let git = self
            .tools
            .git
            .as_deref()
            .context("git executable is not configured")?;
        let input = serde_json::to_vec(&Request {
            query: QUERY,
            variables: Variables {
                owner,
                name,
                number,
            },
        })?;
        // GitHub uses POST to transport a GraphQL query; the operation itself only reads.
        let args = strings([
            "api",
            "--hostname",
            repo.host(),
            "--method",
            "POST",
            "--input",
            "-",
            "graphql",
        ]);
        let reply = self
            .checked_json(Forge::Github, cwd, args, Some(&input))
            .await?;
        let facts = verified_facts(&reply, repo, status, head)?;

        // The branch, commit, and origin can all change while the forge read is in flight.
        let (current, branch, actual_head) = tokio::try_join!(
            self.discover(cwd),
            self.command(git, cwd, strings(["branch", "--show-current"]), None),
            self.command(git, cwd, strings(["rev-parse", "--verify", "HEAD"]), None)
        )?;
        ensure!(
            current.as_ref() == Some(repo)
                && branch.status.success()
                && std::str::from_utf8(&branch.stdout)?.trim() == status.head_ref_name
                && actual_head.status.success()
                && std::str::from_utf8(&actual_head.stdout)?
                    .trim()
                    .eq_ignore_ascii_case(head),
            "checkout changed during GitHub facts read"
        );
        Ok(facts)
    }
}

fn verified_facts(
    reply: &Value,
    repo: &Repository,
    status: &ChangeRequest,
    head: &str,
) -> Result<Value> {
    ensure!(
        reply["errors"].is_null() || reply["errors"].as_array().is_some_and(Vec::is_empty),
        "GitHub facts query was incomplete"
    );
    let repository = &reply["data"]["repository"];
    let pr = &repository["pullRequest"];
    ensure!(
        repository["nameWithOwner"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(repo.project_path()))
            && pr["number"].as_u64() == Some(status.number)
            && pr["baseRefName"].as_str() == Some(&status.base_ref_name)
            && pr["headRefName"].as_str() == Some(&status.head_ref_name)
            && pr["headRefOid"]
                .as_str()
                .is_some_and(|oid| oid.eq_ignore_ascii_case(head)),
        "GitHub facts did not match the selected change request"
    );
    Ok(project(repository, pr))
}

pub(crate) fn github_merge_facts_defaults() -> Value {
    project(&Value::Null, &Value::Null)
}

fn project(repository: &Value, pr: &Value) -> Value {
    let state = pr["mergeStateStatus"].as_str().filter(|value| {
        matches!(
            *value,
            "BEHIND"
                | "BLOCKED"
                | "CLEAN"
                | "DIRTY"
                | "DRAFT"
                | "HAS_HOOKS"
                | "UNKNOWN"
                | "UNSTABLE"
        )
    });
    let request = pr.get("autoMergeRequest");
    let auto_merge_request = request.and_then(auto_merge);
    let queue_enabled = pr["isMergeQueueEnabled"].as_bool();
    let in_queue = pr["isInMergeQueue"].as_bool();
    // Unknown queue or auto-merge state must not make the legacy client offer a merge.
    let blockers_known = queue_enabled.is_some()
        && in_queue.is_some()
        && (request.is_some_and(Value::is_null) || auto_merge_request.is_some());
    json!({
        "mergeStateStatus": state.filter(|v| blockers_known || !matches!(*v, "CLEAN" | "HAS_HOOKS")),
        "autoMergeRequest": auto_merge_request,
        "viewerCanEnableAutoMerge": blockers_known && is_true(pr, "viewerCanEnableAutoMerge"),
        "viewerCanDisableAutoMerge": is_true(pr, "viewerCanDisableAutoMerge"),
        "viewerCanMergeAsAdmin": is_true(pr, "viewerCanMergeAsAdmin"),
        "viewerCanUpdateBranch": is_true(pr, "viewerCanUpdateBranch"),
        "repository": {
            "autoMergeAllowed": is_true(repository, "autoMergeAllowed"),
            "mergeCommitAllowed": is_true(repository, "mergeCommitAllowed"),
            "squashMergeAllowed": is_true(repository, "squashMergeAllowed"),
            "rebaseMergeAllowed": is_true(repository, "rebaseMergeAllowed"),
            "viewerDefaultMergeMethod": method(&repository["viewerDefaultMergeMethod"]),
        },
        "isMergeQueueEnabled": queue_enabled.unwrap_or(false),
        "isInMergeQueue": in_queue.unwrap_or(false),
    })
}

fn is_true(object: &Value, key: &str) -> bool {
    object[key].as_bool() == Some(true)
}

fn method(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|value| matches!(*value, "MERGE" | "SQUASH" | "REBASE"))
}

fn auto_merge(request: &Value) -> Option<Value> {
    let enabled_at = request["enabledAt"]
        .as_str()
        .filter(|value| value.len() <= 64 && chrono::DateTime::parse_from_rfc3339(value).is_ok());
    let merge_method = method(&request["mergeMethod"]);
    let enabled_by = request["enabledBy"]["login"].as_str().filter(|value| {
        !value.is_empty()
            && value.len() <= 100
            && value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'[' | b']')
            })
    });
    (enabled_at.is_some() || merge_method.is_some() || enabled_by.is_some()).then(|| {
        json!({
            "enabledAt": enabled_at,
            "mergeMethod": merge_method,
            "enabledBy": enabled_by,
        })
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{Hosts, Tools};
    use std::{fs, os::unix::fs::PermissionsExt};

    const HEAD: &str = "0123456789012345678901234567890123456789";

    #[tokio::test]
    async fn sends_read_only_variables_and_rejects_a_changed_checkout_or_reply() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let gh = cwd.join("gh");
        let git = cwd.join("git");
        for (path, script) in [
            (
                &gh,
                r#"#!/usr/bin/python3
import json, pathlib, sys
assert sys.argv[1:] == ['api', '--hostname', 'host.example', '--method', 'POST', '--input', '-', 'graphql']
request = json.load(sys.stdin)
assert request['query'].strip().startswith('query PullRequestStatusFacts($owner: String!, $name: String!, $number: Int!)')
assert 'mutation' not in request['query']
assert request['variables'] == dict(owner='Fixture', name='Demo', number=19)
print(pathlib.Path('response.json').read_text())
"#,
            ),
            (
                &git,
                r#"#!/usr/bin/python3
import pathlib, sys
args = sys.argv[1:]
print({('config', '--local', '--get', 'remote.origin.url'): 'git@ssh.example:Fixture/Demo.git',
       ('branch', '--show-current'): 'topic',
       ('rev-parse', '--verify', 'HEAD'): pathlib.Path('head').read_text()}[tuple(args)])
"#,
            ),
        ] {
            fs::write(path, script)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        fs::write(cwd.join("head"), HEAD)?;
        let mut hosts = Hosts::default();
        hosts.insert("ssh.example", Forge::Github, "host.example")?;
        let client = ForgeClient::new(
            Tools {
                gh: Some(gh),
                git: Some(git),
                ..Tools::default()
            },
            hosts,
        );
        let repo = client.parse_remote("git@ssh.example:Fixture/Demo.git")?;
        let status = parse::github(
            &json!({
                "number":19,"title":"PR","url":"https://host.example/Fixture/Demo/pull/19",
                "state":"OPEN","baseRefName":"main","headRefName":"topic","headRefOid":HEAD,
            }),
            &repo,
            true,
        )?;
        let mut response = json!({"data":{"repository":{
            "nameWithOwner":"fixture/demo","autoMergeAllowed":true,
            "mergeCommitAllowed":true,"squashMergeAllowed":true,"rebaseMergeAllowed":false,
            "viewerDefaultMergeMethod":"SQUASH",
            "pullRequest":{
                "number":19,"baseRefName":"main","headRefName":"topic","headRefOid":HEAD,
                "mergeStateStatus":"BLOCKED","viewerCanEnableAutoMerge":true,
                "viewerCanDisableAutoMerge":true,"viewerCanMergeAsAdmin":false,
                "viewerCanUpdateBranch":true,"isMergeQueueEnabled":false,"isInMergeQueue":false,
                "autoMergeRequest":{"enabledAt":"2026-12-20T13:12:00Z","mergeMethod":"SQUASH","enabledBy":{"login":"fixture[bot]","name":"private-marker"}},
                "extra":"private-marker",
            }
        }}});
        let response_path = cwd.join("response.json");
        fs::write(&response_path, response.to_string())?;
        let facts = client.github_merge_facts(&repo, &cwd, &status).await?;
        assert_eq!(
            facts,
            json!({
                "mergeStateStatus":"BLOCKED",
                "autoMergeRequest":{"enabledAt":"2026-12-20T13:12:00Z","mergeMethod":"SQUASH","enabledBy":"fixture[bot]"},
                "viewerCanEnableAutoMerge":true,"viewerCanDisableAutoMerge":true,
                "viewerCanMergeAsAdmin":false,"viewerCanUpdateBranch":true,
                "repository":{"autoMergeAllowed":true,"mergeCommitAllowed":true,"squashMergeAllowed":true,
                    "rebaseMergeAllowed":false,"viewerDefaultMergeMethod":"SQUASH"},
                "isMergeQueueEnabled":false,"isInMergeQueue":false,
            })
        );

        let repo_node = &response["data"]["repository"];
        for (pointer, value) in [
            ("/nameWithOwner", json!("other/demo")),
            ("/pullRequest/number", json!(20)),
            ("/pullRequest/headRefOid", json!("f".repeat(40))),
            ("/pullRequest/baseRefName", json!("elsewhere")),
            ("/pullRequest/headRefName", json!("other-topic")),
        ] {
            let mut wrong = repo_node.clone();
            *wrong.pointer_mut(pointer).unwrap() = value;
            fs::write(
                &response_path,
                json!({"data":{"repository":wrong}}).to_string(),
            )?;
            assert!(
                client
                    .github_merge_facts(&repo, &cwd, &status)
                    .await
                    .is_err(),
                "{pointer}"
            );
        }
        fs::write(cwd.join("head"), "a".repeat(40))?;
        fs::write(&response_path, response.to_string())?;
        assert!(
            client
                .github_merge_facts(&repo, &cwd, &status)
                .await
                .is_err()
        );

        fs::write(cwd.join("head"), HEAD)?;
        response["errors"] = json!([{"message":"private-marker"}]);
        fs::write(&response_path, response.to_string())?;
        let failure = client
            .github_merge_facts(&repo, &cwd, &status)
            .await
            .unwrap_err();
        assert!(!failure.to_string().contains("private-marker"));
        Ok(())
    }

    #[test]
    fn unavailable_or_malformed_facts_cannot_offer_direct_merge() {
        assert_eq!(
            github_merge_facts_defaults(),
            json!({
                "mergeStateStatus":null,"autoMergeRequest":null,
                "viewerCanEnableAutoMerge":false,"viewerCanDisableAutoMerge":false,
                "viewerCanMergeAsAdmin":false,"viewerCanUpdateBranch":false,
                "repository":{"autoMergeAllowed":false,"mergeCommitAllowed":false,"squashMergeAllowed":false,
                    "rebaseMergeAllowed":false,"viewerDefaultMergeMethod":null},
                "isMergeQueueEnabled":false,"isInMergeQueue":false,
            })
        );
        let repo = json!({"mergeCommitAllowed":"true","squashMergeAllowed":true,"viewerDefaultMergeMethod":"private-marker"});
        let mut pr = json!({"mergeStateStatus":"CLEAN", "viewerCanEnableAutoMerge":true,
            "viewerCanMergeAsAdmin":"true","isMergeQueueEnabled":false,"isInMergeQueue":"false",
            "autoMergeRequest":{"enabledAt":"private-marker","mergeMethod":"private-marker","enabledBy":{"login":"private marker"}},
        });
        let facts = project(&repo, &pr);
        assert!(facts["mergeStateStatus"].is_null());
        assert!(facts["autoMergeRequest"].is_null());
        assert_eq!(facts["viewerCanEnableAutoMerge"], false);
        assert_eq!(facts["viewerCanMergeAsAdmin"], false);
        assert_eq!(facts["repository"]["mergeCommitAllowed"], false);
        assert_eq!(facts["repository"]["squashMergeAllowed"], true);
        assert!(!facts.to_string().contains("private-marker"));

        pr["isInMergeQueue"] = json!(true);
        pr["autoMergeRequest"] = Value::Null;
        let facts = project(&repo, &pr);
        assert_eq!(facts["isInMergeQueue"], true);
        assert_eq!(facts["mergeStateStatus"], "CLEAN");
    }
}
