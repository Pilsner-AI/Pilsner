//! Typed change-request access through explicitly configured forge tools.
mod bridge;
mod command;
mod github_facts;
mod model;
mod parse;
mod read;
mod remote;
mod repository_search;
mod watch;
pub use watch::{WatchAddress, WatchCheckState, WatchSnapshot, WatchStatus};

pub use bridge::{
    CreateOutcomeUnknown, CreatedPull, ForgeAccess, ForgeBridge, ForgeConfig, ForgeHostConfig,
    MergeOutcomeUnknown, PreparedCreate, PreparedMerge,
};
pub use model::{
    AuthState, ChangeRequest, Check, CheckStatus, ChecksStatus, Mergeable, MetadataEdit,
    ReviewDecision, SafeAction, State,
};
pub use remote::{Forge, Hosts, Repository};
pub use repository_search::RepositorySearchError;

use anyhow::{Context, Result, ensure};
use command::{Output, run};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

const GH_VIEW_FIELDS: &str = "number,title,url,body,state,baseRefName,headRefName,headRefOid,isDraft,mergeable,reviewDecision,statusCheckRollup,labels,updatedAt";

/// Explicitly trusted Gitea-family write path, separate from tea's read login.
/// The token is passed via stdin to curl and never added to command arguments.
#[derive(Clone, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GiteaWrite {
    pub token: String,
}

#[derive(Clone, Default)]
pub struct Tools {
    pub git: Option<PathBuf>,
    pub gh: Option<PathBuf>,
    pub glab: Option<PathBuf>,
    pub tea: Option<PathBuf>,
    pub curl: Option<PathBuf>,
    pub tea_logins: BTreeMap<String, String>,
    pub gitea_write: BTreeMap<String, GiteaWrite>,
    /// Only this environment is passed to the tools. Pass authorized CLI
    /// config locations or credentials explicitly when needed.
    pub env: BTreeMap<String, String>,
}

#[derive(Clone)]
pub struct ForgeClient {
    tools: Tools,
    hosts: Hosts,
    timeout: Duration,
    allow_writes: bool,
}

impl ForgeClient {
    pub fn new(tools: Tools, hosts: Hosts) -> Self {
        Self {
            tools,
            hosts,
            timeout: Duration::from_secs(10),
            allow_writes: false,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_writes(mut self, allowed: bool) -> Self {
        self.allow_writes = allowed;
        self
    }

    pub fn parse_remote(&self, remote: &str) -> Result<Repository> {
        Repository::parse(remote, &self.hosts)
    }

    pub async fn discover(&self, cwd: &Path) -> Result<Option<Repository>> {
        let git = self
            .tools
            .git
            .as_deref()
            .context("git executable is not configured")?;
        let result = self
            .command(
                git,
                cwd,
                strings(["config", "--local", "--get", "remote.origin.url"]),
                None,
            )
            .await?;
        if !result.status.success() {
            if result.status.code() == Some(1) && result.stderr.is_empty() {
                return Ok(None);
            }
            anyhow::bail!("could not read local git remote");
        }
        let value = std::str::from_utf8(&result.stdout)
            .context("Git remote is not UTF-8")?
            .trim();
        Ok(Some(self.parse_remote(value)?))
    }

    pub async fn auth_state(&self, repo: &Repository, cwd: &Path) -> AuthState {
        let Some(tool) = self.tool(repo.forge()) else {
            return AuthState::CliMissing;
        };
        let args = if repo.forge().tea() {
            match self.tea_args(repo, "user") {
                Ok(args) => args,
                Err(_) => return AuthState::Unauthenticated,
            }
        } else {
            strings(["auth", "status", "--hostname", repo.host()])
        };
        let result = match self.command(tool, cwd, args, None).await {
            Ok(result) => result,
            Err(error) => {
                return if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                {
                    AuthState::CliMissing
                } else {
                    AuthState::Error
                };
            }
        };
        if repo.forge().tea() {
            return match parse::tea_body(&result.stdout, &result.stderr) {
                Ok((200..=299, _)) if result.status.success() => AuthState::Authenticated,
                Ok((401 | 403, _)) => AuthState::Unauthenticated,
                _ => AuthState::Error,
            };
        }
        if result.status.success() {
            return AuthState::Authenticated;
        }
        // GitHub App installation tokens can call the repository API but are
        // rejected by `gh auth status` because they have no user identity.
        // Probe the scoped repository before treating that token as logged out.
        if repo.forge() == Forge::Github {
            let path = format!("api repos/{}", repo.project_path());
            if let Ok(probe) = self.command(tool, cwd, vec![path], None).await {
                if probe.status.success() {
                    return AuthState::Authenticated;
                }
            }
        }
        let details = [result.stdout, result.stderr].concat();
        let text = String::from_utf8_lossy(&details).to_ascii_lowercase();
        if [
            "not logged",
            "not authenticated",
            "authentication failed",
            "invalid token",
            "not a known host",
            "401 unauthorized",
        ]
        .iter()
        .any(|v| text.contains(v))
        {
            AuthState::Unauthenticated
        } else {
            AuthState::Error
        }
    }

    /// One bounded page. The returned entries are summary facts; inspect an
    /// entry to load rich review decisions and check runs.
    pub async fn list(
        &self,
        repo: &Repository,
        cwd: &Path,
        state: State,
        limit: u8,
    ) -> Result<Vec<ChangeRequest>> {
        ensure!(
            (1..=100).contains(&limit),
            "forge page size must be between 1 and 100"
        );
        let common = match state {
            State::Open => "open",
            State::Closed | State::Merged => "closed",
            State::All => "all",
        };
        let resource = match repo.forge() {
            Forge::Github => format!(
                "repos/{}/pulls?state={common}&per_page={limit}&sort=updated&direction=desc",
                repo.project_path()
            ),
            Forge::Gitlab => {
                let state = match state {
                    State::Open => "&state=opened",
                    State::Closed => "&state=closed",
                    State::Merged => "&state=merged",
                    State::All => "",
                };
                format!(
                    "projects/{}/merge_requests?per_page={limit}&order_by=updated_at&sort=desc{state}",
                    repo.encoded_path()
                )
            }
            _ => format!(
                "repos/{}/pulls?state={common}&limit={limit}&page=1",
                repo.project_path()
            ),
        };
        let data = self.get(repo, cwd, &resource).await?;
        let items = data
            .as_array()
            .context("forge listing did not return an array")?;
        let mut result = Vec::new();
        for item in items.iter().take(usize::from(limit)) {
            let value = decode(repo, item, false)?;
            if state == State::All || value.state == state {
                result.push(value);
            }
        }
        Ok(result)
    }

    pub async fn inspect(
        &self,
        repo: &Repository,
        cwd: &Path,
        number: u64,
    ) -> Result<ChangeRequest> {
        ensure!(number > 0, "change request number must be positive");
        if repo.forge() == Forge::Github {
            let value = self.github_view(repo, cwd, number).await?;
            let result = decode(repo, &value, true)?;
            ensure!(
                result.number == number,
                "forge returned a different change request"
            );
            return Ok(result);
        }
        let resource = resource(repo, number);
        let item = self.get(repo, cwd, &resource).await?;
        let mut result = decode(repo, &item, true)?;
        ensure!(
            result.number == number,
            "forge returned a different change request"
        );
        if repo.forge() == Forge::Gitlab {
            let approvals = format!("{resource}/approvals");
            let pipeline = item["head_pipeline"]["id"].as_u64().filter(|v| *v > 0);
            let jobs = pipeline.map(|id| {
                format!(
                    "projects/{}/pipelines/{id}/jobs?per_page=100",
                    repo.encoded_path()
                )
            });
            let (approvals, jobs) = tokio::join!(self.get(repo, cwd, &approvals), async {
                if let Some(jobs) = jobs {
                    self.get(repo, cwd, &jobs).await.map(Some)
                } else {
                    Ok(None)
                }
            });
            match approvals {
                Ok(approvals) => {
                    result.review_decision = if approvals["approved"] == true
                        || approvals["approvals_required"]
                            .as_u64()
                            .is_some_and(|n| n > 0)
                            && approvals["approvals_left"].as_u64() == Some(0)
                    {
                        Some(ReviewDecision::Approved)
                    } else if approvals["approvals_left"].as_u64().is_some_and(|n| n > 0) {
                        Some(ReviewDecision::Pending)
                    } else {
                        None
                    };
                }
                Err(_) => result.warnings.push("GitLab approvals unavailable"),
            }
            match jobs {
                Ok(Some(jobs)) => {
                    let rows = jobs
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(100)
                        .filter_map(|v| {
                            Some(parse::check(
                                parse::optional(v, "name")?,
                                parse::optional(v, "status")?,
                                parse::optional(v, "web_url"),
                                parse::optional(v, "stage"),
                            ))
                        })
                        .collect::<Vec<_>>();
                    if !rows.is_empty() {
                        result.checks = rows;
                    }
                }
                Err(_) => result.warnings.push("GitLab pipeline jobs unavailable"),
                _ => (),
            }
        } else {
            let reviews = format!("{resource}/reviews?limit=50");
            let statuses = result.head_sha.as_ref().map(|sha| {
                format!(
                    "repos/{}/commits/{sha}/statuses?limit=100",
                    repo.project_path()
                )
            });
            let (reviews, statuses) = tokio::join!(self.get(repo, cwd, &reviews), async {
                if let Some(path) = statuses {
                    self.get(repo, cwd, &path).await.map(Some)
                } else {
                    Ok(None)
                }
            });
            match reviews {
                Ok(reviews) => {
                    result.review_decision = reviews
                        .as_array()
                        .and_then(|rows| tea_review(rows.iter().take(50)))
                }
                Err(_) => result.warnings.push("Gitea reviews unavailable"),
            }
            match statuses {
                Ok(Some(statuses)) => {
                    result.checks = statuses
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(100)
                        .filter_map(|v| {
                            Some(parse::check(
                                parse::optional(v, "context")?,
                                parse::optional(v, "status")?,
                                parse::optional(v, "target_url"),
                                None,
                            ))
                        })
                        .collect();
                }
                Err(_) => result.warnings.push("Gitea commit checks unavailable"),
                _ => (),
            }
        }
        result.finish();
        Ok(result)
    }

    pub async fn current(&self, repo: &Repository, cwd: &Path) -> Result<Option<ChangeRequest>> {
        let git = self
            .tools
            .git
            .as_deref()
            .context("git executable is not configured")?;
        let result = self
            .command(git, cwd, strings(["branch", "--show-current"]), None)
            .await?;
        ensure!(result.status.success(), "could not resolve local branch");
        let branch = std::str::from_utf8(&result.stdout)?.trim();
        let resolved = self
            .command(git, cwd, strings(["rev-parse", "--verify", "HEAD"]), None)
            .await?;
        ensure!(resolved.status.success(), "could not resolve local HEAD");
        let sha = std::str::from_utf8(&resolved.stdout)?.trim();
        ensure!(parse::valid_sha(sha), "invalid local HEAD");
        // A matching branch alone could refer to a fork's change request.
        for state in [State::Open, State::All] {
            let mut matching = self
                .list(repo, cwd, state, 100)
                .await?
                .into_iter()
                .filter(|v| {
                    (branch.is_empty() || v.head_ref_name == branch)
                        && v.head_sha.as_deref() == Some(sha)
                        && (state == State::Open
                            || matches!(v.state, State::Closed | State::Merged))
                });
            let Some(entry) = matching.next() else {
                continue;
            };
            ensure!(
                matching.next().is_none(),
                "multiple change requests share this branch; select a request number"
            );
            let inspected = self.inspect(repo, cwd, entry.number).await?;
            ensure!(
                (branch.is_empty() || inspected.head_ref_name == branch)
                    && inspected.head_sha.as_deref() == Some(sha)
                    && self.discover(cwd).await?.as_ref() == Some(repo),
                "change request head changed during status read"
            );
            return Ok(Some(inspected));
        }
        Ok(None)
    }

    /// Updates only title or body. No merge, push, or arbitrary CLI operation.
    pub async fn edit(
        &self,
        repo: &Repository,
        cwd: &Path,
        number: u64,
        change: &MetadataEdit,
    ) -> Result<()> {
        ensure!(self.allow_writes, "forge writes are disabled");
        ensure!(number > 0, "change request number must be positive");
        ensure!(
            change.title.is_some() || change.body.is_some(),
            "metadata edit is empty"
        );
        let mut payload = serde_json::Map::new();
        if let Some(title) = &change.title {
            ensure!(
                !title.trim().is_empty()
                    && title.len() <= 256
                    && !title.chars().any(char::is_control),
                "invalid change request title"
            );
            payload.insert("title".into(), json!(title));
        }
        if let Some(body) = &change.body {
            ensure!(
                body.len() <= 32 * 1024 && !body.contains('\0'),
                "invalid change request body"
            );
            payload.insert(
                if repo.forge() == Forge::Gitlab {
                    "description"
                } else {
                    "body"
                }
                .into(),
                json!(body),
            );
        }
        self.write(repo, cwd, number, Value::Object(payload)).await
    }

    pub async fn act(
        &self,
        repo: &Repository,
        cwd: &Path,
        number: u64,
        action: SafeAction,
    ) -> Result<()> {
        ensure!(self.allow_writes, "forge writes are disabled");
        ensure!(number > 0, "change request number must be positive");
        let state = match (repo.forge(), action) {
            (Forge::Gitlab, SafeAction::Close) => json!({"state_event":"close"}),
            (Forge::Gitlab, SafeAction::Reopen) => json!({"state_event":"reopen"}),
            (_, SafeAction::Close) => json!({"state":"closed"}),
            (_, SafeAction::Reopen) => json!({"state":"open"}),
        };
        self.write(repo, cwd, number, state).await
    }

    async fn write(
        &self,
        repo: &Repository,
        cwd: &Path,
        number: u64,
        payload: Value,
    ) -> Result<()> {
        let path = resource(repo, number);
        if repo.forge().tea() {
            let conf = self
                .tools
                .gitea_write
                .get(repo.host())
                .context("Gitea writes require an explicitly authorized host credential")?;
            let curl = self
                .tools
                .curl
                .as_deref()
                .context("Gitea writes require a configured curl executable")?;
            ensure!(
                (1..=512).contains(&conf.token.len())
                    && conf
                        .token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                "invalid Gitea token format"
            );
            // curl config-file quoted string escapes are a subset of the JSON
            // escapes used here. Request data and credentials stay off argv.
            let config = format!(
                "header = \"Authorization: token {}\"\nheader = \"Content-Type: application/json\"\ndata = {}\n",
                conf.token,
                serde_json::to_string(&payload.to_string())?
            );
            let authority = repo.host();
            let url = format!("https://{authority}/api/v1/{path}");
            let args = strings([
                "--disable",
                "--silent",
                "--show-error",
                "--fail-with-body",
                "--proto",
                "=https",
                "--request",
                "PATCH",
                "--config",
                "-",
                "--write-out",
                "\n%{http_code}",
                "--url",
                &url,
            ]);
            let result = self
                .command(curl, cwd, args, Some(config.as_bytes()))
                .await?;
            let status = result
                .stdout
                .rsplit(|&byte| byte == b'\n')
                .next()
                .and_then(|value| std::str::from_utf8(value).ok())
                .and_then(|value| value.parse::<u16>().ok());
            ensure!(
                result.status.success()
                    && status.is_some_and(|status| (200..300).contains(&status)),
                "Gitea mutation failed; verify provider state before retrying"
            );
            return Ok(());
        }
        let method = if repo.forge() == Forge::Gitlab {
            "PUT"
        } else {
            "PATCH"
        };
        let args = strings([
            "api",
            "--hostname",
            repo.host(),
            "--method",
            method,
            "--input",
            "-",
            &path,
        ]);
        let data = serde_json::to_vec(&payload)?;
        self.checked_json(repo.forge(), cwd, args, Some(&data))
            .await?;
        Ok(())
    }

    async fn github_view(&self, repo: &Repository, cwd: &Path, number: u64) -> Result<Value> {
        let repo_arg = format!("{}/{}", repo.host(), repo.project_path());
        let number_arg = number.to_string();
        let args = strings([
            "pr",
            "view",
            &number_arg,
            "--repo",
            &repo_arg,
            "--json",
            GH_VIEW_FIELDS,
        ]);
        self.checked_json(repo.forge(), cwd, args, None).await
    }

    async fn get(&self, repo: &Repository, cwd: &Path, path: &str) -> Result<Value> {
        if repo.forge().tea() {
            let cli = self
                .tools
                .tea
                .as_deref()
                .context("tea executable is not configured")?;
            let result = self
                .command(cli, cwd, self.tea_args(repo, path)?, None)
                .await?;
            let (status, body) = parse::tea_body(&result.stdout, &result.stderr)?;
            ensure!(
                result.status.success() && (200..300).contains(&status),
                "Gitea API returned HTTP {status}"
            );
            return parse_json(&body);
        }
        let args = strings(["api", "--hostname", repo.host(), "--method", "GET", path]);
        self.checked_json(repo.forge(), cwd, args, None).await
    }

    fn tea_args(&self, repo: &Repository, path: &str) -> Result<Vec<String>> {
        let login = self
            .tools
            .tea_logins
            .get(repo.host())
            .context("no trusted tea login for this forge host")?;
        ensure!(
            !login.is_empty()
                && login.len() <= 128
                && !login.starts_with('-')
                && login
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
            "invalid tea login alias"
        );
        Ok(strings(["api", "--login", login, "-i", path]))
    }

    fn tool(&self, forge: Forge) -> Option<&Path> {
        match forge {
            Forge::Github => self.tools.gh.as_deref(),
            Forge::Gitlab => self.tools.glab.as_deref(),
            _ => self.tools.tea.as_deref(),
        }
    }

    async fn checked_json(
        &self,
        forge: Forge,
        cwd: &Path,
        args: Vec<String>,
        input: Option<&[u8]>,
    ) -> Result<Value> {
        let tool = self.tool(forge).context("forge CLI is not configured")?;
        let result = self.command(tool, cwd, args, input).await?;
        ensure!(
            result.status.success(),
            "forge tool failed; verify credentials or provider state"
        );
        parse_json(&result.stdout)
    }

    async fn command(
        &self,
        tool: &Path,
        cwd: &Path,
        args: Vec<String>,
        input: Option<&[u8]>,
    ) -> Result<Output> {
        run(tool, cwd, &self.tools.env, &args, input, self.timeout).await
    }
}

fn parse_json(bytes: &[u8]) -> Result<Value> {
    serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!("forge did not return valid JSON"))
}

fn decode(repo: &Repository, item: &Value, detailed: bool) -> Result<ChangeRequest> {
    match repo.forge() {
        Forge::Github => parse::github(item, repo, detailed),
        Forge::Gitlab => parse::gitlab(item, repo),
        _ => parse::tea(item, repo),
    }
}

fn resource(repo: &Repository, number: u64) -> String {
    if repo.forge() == Forge::Gitlab {
        format!("projects/{}/merge_requests/{number}", repo.encoded_path())
    } else {
        format!("repos/{}/pulls/{number}", repo.project_path())
    }
}

fn strings<const N: usize>(a: [&str; N]) -> Vec<String> {
    a.into_iter().map(str::to_owned).collect()
}

fn tea_review<'a>(reviews: impl IntoIterator<Item = &'a Value>) -> Option<ReviewDecision> {
    use std::collections::HashMap;
    let mut last = HashMap::new();
    for review in reviews {
        if review["dismissed"] == true {
            continue;
        }
        let (Some(user), Some(id)) = (review["user"]["id"].as_u64(), review["id"].as_u64()) else {
            continue;
        };
        let state = match review["state"].as_str() {
            Some("APPROVED") => ReviewDecision::Approved,
            Some("REQUEST_CHANGES" | "CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
            _ => continue,
        };
        if last.get(&user).is_none_or(|(prev, _)| id > *prev) {
            last.insert(user, (id, state));
        }
    }
    if last
        .values()
        .any(|(_, s)| *s == ReviewDecision::ChangesRequested)
    {
        Some(ReviewDecision::ChangesRequested)
    } else if last.values().any(|(_, s)| *s == ReviewDecision::Approved) {
        Some(ReviewDecision::Approved)
    } else {
        None
    }
}
