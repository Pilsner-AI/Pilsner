use super::ForgeBridge;
use crate::{Forge, ForgeClient, Repository, resource, strings};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const PAGE_SIZE: usize = 100;
const ENABLE: &str = "enablePullRequestAutoMerge";
const DISABLE: &str = "disablePullRequestAutoMerge";
const ENABLE_QUERY: &str = "mutation($input: EnablePullRequestAutoMergeInput!) { enablePullRequestAutoMerge(input: $input) { pullRequest { id } } }";
const DISABLE_QUERY: &str = "mutation($input: DisablePullRequestAutoMergeInput!) { disablePullRequestAutoMerge(input: $input) { pullRequest { id } } }";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    fn graphql(self) -> &'static str {
        match self {
            Self::Merge => "MERGE",
            Self::Squash => "SQUASH",
            Self::Rebase => "REBASE",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields, rename_all_fields = "camelCase")]
enum Request {
    #[serde(rename = "checkout_pr_merge_request")]
    Merge {
        cwd: String,
        request_id: String,
        merge_method: MergeMethod,
    },
    #[serde(
        rename = "checkout.forge.set_auto_merge.request",
        alias = "checkout.github.set_auto_merge.request"
    )]
    AutoMerge {
        cwd: String,
        request_id: String,
        enabled: bool,
        #[serde(default, deserialize_with = "optional_method")]
        merge_method: Option<MergeMethod>,
    },
}

fn optional_method<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<MergeMethod>, D::Error> {
    MergeMethod::deserialize(deserializer).map(Some)
}

#[derive(Clone, Copy)]
enum Operation {
    Merge(MergeMethod),
    Enable(MergeMethod),
    Disable,
}

impl Request {
    fn operation(self) -> Result<Operation> {
        let (cwd, id, operation) = match self {
            Self::Merge {
                cwd,
                request_id,
                merge_method,
            } => (cwd, request_id, Operation::Merge(merge_method)),
            Self::AutoMerge {
                cwd,
                request_id,
                enabled,
                merge_method,
            } => {
                let operation = match (enabled, merge_method) {
                    (true, Some(method)) => Operation::Enable(method),
                    (false, None) => Operation::Disable,
                    (true, None) => anyhow::bail!("auto-merge enable requires a merge method"),
                    (false, Some(_)) => {
                        anyhow::bail!("auto-merge disable does not accept a merge method")
                    }
                };
                (cwd, request_id, operation)
            }
        };
        ensure!(
            cwd.len() <= 4096
                && Path::new(&cwd).is_absolute()
                && !cwd.chars().any(char::is_control),
            "invalid forge request working directory"
        );
        ensure!(
            !id.trim().is_empty() && id.len() <= 512 && !id.chars().any(char::is_control),
            "invalid forge request ID"
        );
        // The caller supplies the authorized cwd separately; the wire value never selects it.
        Ok(operation)
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Pull {
    number: u64,
    node_id: String,
    state: String,
    head: Head,
    base: Base,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Head {
    #[serde(rename = "ref")]
    reference: String,
    sha: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Base {
    #[serde(rename = "ref")]
    reference: String,
    repo: BaseRepository,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct BaseRepository {
    id: u64,
    full_name: String,
}

struct Checkout {
    repository: Repository,
    head: Head,
}

/// An opaque, single-use PR mutation obtained through read-only preparation.
pub struct PreparedMerge {
    cwd: PathBuf,
    configuration: Arc<()>,
    repository: Repository,
    target: Pull,
    operation: Operation,
    attempted: AtomicBool,
}

impl PreparedMerge {
    /// Stable action and target facts for authorization and durable receipts.
    pub fn identity(&self) -> Value {
        let mut identity = json!({
            "forge": "github",
            "host": self.repository.host(),
            "repository": self.target.base.repo.full_name,
            "repositoryId": self.target.base.repo.id,
            "number": self.target.number,
            "nodeId": self.target.node_id,
            "baseRef": self.target.base.reference,
            "headRef": self.target.head.reference,
            "headSha": self.target.head.sha,
        });
        match self.operation {
            Operation::Merge(method) => {
                identity["operation"] = json!("merge");
                identity["mergeMethod"] = json!(method);
            }
            Operation::Enable(method) => {
                identity["operation"] = json!("setAutoMerge");
                identity["enabled"] = json!(true);
                identity["mergeMethod"] = json!(method);
            }
            Operation::Disable => {
                identity["operation"] = json!("setAutoMerge");
                identity["enabled"] = json!(false);
            }
        }
        identity
    }
}

/// A mutation was attempted, but the tool did not acknowledge a definite outcome.
#[derive(Debug)]
pub struct MergeOutcomeUnknown;

impl fmt::Display for MergeOutcomeUnknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GitHub mutation outcome is unknown; verify provider state before retrying")
    }
}

impl std::error::Error for MergeOutcomeUnknown {}

impl ForgeBridge {
    pub fn writes_enabled(&self) -> bool {
        self.network && self.writes
    }

    /// Resolve and inspect a unique open PR without issuing any mutation.
    pub async fn prepare_merge(&self, cwd: &Path, request: &Value) -> Result<PreparedMerge> {
        self.check_merge_access(cwd)?;
        let operation = serde_json::from_value::<Request>(request.clone())
            .map_err(|_| anyhow::anyhow!("invalid forge merge request"))?
            .operation()?;
        let checkout = self.client.merge_checkout(cwd).await?;
        let target = self.client.matching_pull(cwd, &checkout).await?;
        let inspected = self
            .client
            .inspect_merge_target(cwd, &checkout, target.number)
            .await?;
        ensure!(
            inspected == target,
            "GitHub pull request changed during inspection"
        );
        Ok(PreparedMerge {
            cwd: cwd.to_path_buf(),
            configuration: Arc::clone(&self.configuration),
            repository: checkout.repository,
            target,
            operation,
            attempted: AtomicBool::new(false),
        })
    }

    /// Refresh the prepared target before the host performs its final authorization check.
    pub async fn recheck_merge(&self, cwd: &Path, prepared: &PreparedMerge) -> Result<()> {
        self.check_prepared(cwd, prepared)?;
        let checkout = self.client.merge_checkout(cwd).await?;
        ensure!(
            same_repository(&checkout.repository, &prepared.repository)
                && checkout.head == prepared.target.head,
            "checkout has changed since the GitHub mutation was prepared"
        );
        let inspected = self
            .client
            .inspect_merge_target(cwd, &checkout, prepared.target.number)
            .await?;
        ensure!(
            inspected == prepared.target,
            "GitHub pull request changed since the mutation was prepared"
        );
        Ok(())
    }

    /// Issue only the prepared mutation after host authorization. No discovery or retries.
    pub async fn execute_merge(&self, cwd: &Path, prepared: &PreparedMerge) -> Result<()> {
        self.check_prepared(cwd, prepared)?;
        ensure!(
            !prepared.attempted.swap(true, Ordering::AcqRel),
            "prepared GitHub mutation has already been attempted"
        );
        self.client.apply_merge(cwd, prepared).await
    }

    fn check_merge_access(&self, cwd: &Path) -> Result<()> {
        ensure!(
            cwd.is_absolute(),
            "forge requires a registered absolute working directory"
        );
        ensure!(self.network, "forge network access is disabled");
        ensure!(self.writes, "forge writes are disabled");
        ensure!(
            self.client.tools.gh.is_some(),
            "GitHub CLI is not configured"
        );
        Ok(())
    }

    fn check_prepared(&self, cwd: &Path, prepared: &PreparedMerge) -> Result<()> {
        self.check_merge_access(cwd)?;
        ensure!(
            Arc::ptr_eq(&self.configuration, &prepared.configuration) && cwd == prepared.cwd,
            "prepared GitHub mutation belongs to another forge configuration or checkout"
        );
        ensure!(
            !prepared.attempted.load(Ordering::Acquire),
            "prepared GitHub mutation has already been attempted"
        );
        Ok(())
    }
}

impl ForgeClient {
    async fn merge_checkout(&self, cwd: &Path) -> Result<Checkout> {
        let git = self
            .tools
            .git
            .as_deref()
            .context("git executable is not configured")?;
        let origin = self
            .command(
                git,
                cwd,
                strings(["config", "--local", "--get-all", "remote.origin.url"]),
                None,
            )
            .await?;
        ensure!(
            origin.status.success(),
            "could not read a configured Git origin"
        );
        let origin = std::str::from_utf8(&origin.stdout)
            .map_err(|_| anyhow::anyhow!("invalid Git origin"))?;
        let mut urls = origin.lines();
        let url = urls.next().context("no configured Git origin")?;
        ensure!(urls.next().is_none(), "Git origin is ambiguous");
        let repository = self
            .parse_remote(url)
            .map_err(|_| anyhow::anyhow!("Git origin is not a configured forge repository"))?;
        ensure!(
            repository.forge() == Forge::Github,
            "pull request merge and auto-merge are supported on GitHub only"
        );
        let branch = self
            .command(git, cwd, strings(["branch", "--show-current"]), None)
            .await?;
        let reference = git_line(&branch, "could not resolve local branch")?;
        ensure!(valid_ref(reference), "a named local branch is required");
        let oid = self
            .command(git, cwd, strings(["rev-parse", "--verify", "HEAD"]), None)
            .await?;
        let sha = git_line(&oid, "could not resolve local HEAD")?;
        ensure!(valid_github_sha(sha), "invalid GitHub checkout head SHA");
        Ok(Checkout {
            repository,
            head: Head {
                reference: reference.to_owned(),
                sha: sha.to_owned(),
            },
        })
    }

    async fn matching_pull(&self, cwd: &Path, checkout: &Checkout) -> Result<Pull> {
        let repo = &checkout.repository;
        let path = format!(
            "repos/{}/pulls?state=open&per_page={PAGE_SIZE}&sort=updated&direction=desc",
            repo.project_path()
        );
        let data = self.get(repo, cwd, &path).await?;
        let rows = data
            .as_array()
            .context("GitHub did not return a pull request list")?;
        // A full page cannot prove uniqueness. Do not infer a target from a partial listing.
        ensure!(
            rows.len() < PAGE_SIZE,
            "too many GitHub pull requests to prove a unique match"
        );
        let mut matching = None;
        for row in rows {
            let head = &row["head"];
            let reference = head["ref"]
                .as_str()
                .context("GitHub listing omitted a pull request head branch")?;
            let sha = head["sha"]
                .as_str()
                .filter(|sha| valid_github_sha(sha))
                .context("GitHub listing omitted a valid pull request head SHA")?;
            if reference == checkout.head.reference && sha == checkout.head.sha {
                ensure!(
                    matching.is_none(),
                    "multiple GitHub pull requests match the local branch and HEAD"
                );
                matching = Some(pull_target(row.clone(), checkout)?);
            }
        }
        matching.context("no open GitHub pull request matches the local branch and HEAD")
    }

    async fn inspect_merge_target(
        &self,
        cwd: &Path,
        checkout: &Checkout,
        number: u64,
    ) -> Result<Pull> {
        let repo = &checkout.repository;
        let value = self.get(repo, cwd, &resource(repo, number)).await?;
        pull_target(value, checkout)
    }

    async fn apply_merge(&self, cwd: &Path, prepared: &PreparedMerge) -> Result<()> {
        let repo = &prepared.repository;
        let target = &prepared.target;
        let (method, endpoint, payload) = match prepared.operation {
            Operation::Merge(method) => (
                "PUT",
                format!("{}/merge", resource(repo, target.number)),
                json!({"sha": target.head.sha, "merge_method": method}),
            ),
            Operation::Enable(method) => (
                "POST",
                "graphql".to_owned(),
                json!({"query": ENABLE_QUERY, "variables": {"input": {
                    "pullRequestId": target.node_id,
                    "expectedHeadOid": target.head.sha,
                    "mergeMethod": method.graphql(),
                }}}),
            ),
            // GitHub does not accept an expected head for disable; use the immutable PR ID.
            Operation::Disable => (
                "POST",
                "graphql".to_owned(),
                json!({"query": DISABLE_QUERY, "variables": {"input": {
                    "pullRequestId": target.node_id,
                }}}),
            ),
        };
        let body = serde_json::to_vec(&payload)?;
        let args = strings([
            "api",
            "--hostname",
            repo.host(),
            "--method",
            method,
            "--input",
            "-",
            &endpoint,
        ]);
        let reply = self
            .checked_json(Forge::Github, cwd, args, Some(&body))
            .await
            .map_err(|_| MergeOutcomeUnknown)?;
        match prepared.operation {
            Operation::Merge(_) => {
                ensure!(
                    reply["merged"] != false,
                    "GitHub did not merge the pull request"
                );
                ensure!(
                    reply["merged"] == true && reply["sha"].as_str().is_some_and(valid_github_sha),
                    MergeOutcomeUnknown
                );
            }
            Operation::Enable(_) | Operation::Disable => {
                let field = if matches!(prepared.operation, Operation::Disable) {
                    DISABLE
                } else {
                    ENABLE
                };
                ensure!(
                    reply
                        .get("errors")
                        .is_none_or(|e| e.as_array().is_some_and(Vec::is_empty))
                        && reply["data"][field]["pullRequest"]["id"] == target.node_id,
                    MergeOutcomeUnknown
                );
            }
        }
        Ok(())
    }
}

fn same_repository(left: &Repository, right: &Repository) -> bool {
    left.forge() == right.forge()
        && left.host() == right.host()
        && left
            .project_path()
            .eq_ignore_ascii_case(right.project_path())
}

fn git_line<'a>(output: &'a crate::Output, message: &'static str) -> Result<&'a str> {
    ensure!(output.status.success(), message);
    let text = std::str::from_utf8(&output.stdout).map_err(|_| anyhow::anyhow!(message))?;
    Ok(text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text))
}

fn pull_target(value: Value, checkout: &Checkout) -> Result<Pull> {
    let mut pull = serde_json::from_value::<Pull>(value)
        .map_err(|_| anyhow::anyhow!("invalid GitHub pull request identity"))?;
    ensure!(
        pull.number > 0
            && valid_node_id(&pull.node_id)
            && pull.state == "open"
            && pull.head == checkout.head
            && valid_ref(&pull.base.reference)
            && pull.base.repo.id > 0
            && pull
                .base
                .repo
                .full_name
                .eq_ignore_ascii_case(checkout.repository.project_path()),
        "GitHub pull request does not match the checked out branch, head, and repository"
    );
    pull.base.repo.full_name.make_ascii_lowercase();
    Ok(pull)
}

fn valid_github_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) && sha.bytes().any(|b| b != b'0')
}

fn valid_node_id(id: &str) -> bool {
    (1..=256).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-/+=".contains(&b))
}

fn valid_ref(reference: &str) -> bool {
    (1..=1024).contains(&reference.len())
        && !reference
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
        && reference != "@"
        && !reference.contains("..")
        && !reference.contains("@{")
        && !reference.ends_with('.')
        && reference
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}
