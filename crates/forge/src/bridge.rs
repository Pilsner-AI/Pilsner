#[path = "create.rs"]
mod create;
pub use create::{CreateOutcomeUnknown, CreatedPull, PreparedCreate};

#[path = "merge.rs"]
mod merge;
pub use merge::{MergeOutcomeUnknown, PreparedMerge};

use crate::{
    AuthState, Forge, ForgeClient, GiteaWrite, Hosts, MetadataEdit, Repository, SafeAction, State,
    Tools, read,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForgeHostConfig {
    pub remote_host: String,
    pub forge: Forge,
    pub web_host: String,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForgeConfig {
    pub git: Option<PathBuf>,
    pub gh: Option<PathBuf>,
    pub glab: Option<PathBuf>,
    pub tea: Option<PathBuf>,
    pub curl: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub hosts: Vec<ForgeHostConfig>,
    #[serde(default)]
    pub tea_logins: BTreeMap<String, String>,
    #[serde(default)]
    pub gitea_write: BTreeMap<String, GiteaWrite>,
    #[serde(default)]
    pub allow_network: bool,
    #[serde(default)]
    pub allow_writes: bool,
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForgeAccess {
    Read,
    Write,
}

#[derive(Clone)]
pub struct ForgeBridge {
    client: ForgeClient,
    configuration: Arc<()>,
    network: bool,
    writes: bool,
}

impl ForgeBridge {
    pub fn new(config: ForgeConfig) -> Result<Self> {
        ensure!(
            !config.allow_writes || config.allow_network,
            "forge writes require network opt-in"
        );
        for binary in [
            &config.git,
            &config.gh,
            &config.glab,
            &config.tea,
            &config.curl,
        ]
        .into_iter()
        .flatten()
        {
            ensure!(binary.is_absolute(), "forge tools must use absolute paths");
        }
        ensure!(
            config.hosts.len() <= 128
                && config.tea_logins.len() <= 128
                && config.gitea_write.len() <= 128
                && config.env.len() <= 128,
            "forge configuration exceeds limits"
        );
        let timeout = config.timeout_ms.unwrap_or(10_000);
        ensure!(
            (100..=30_000).contains(&timeout),
            "forge timeout must be 100 through 30000 ms"
        );
        let mut hosts = Hosts::default();
        for entry in config.hosts {
            hosts.insert(&entry.remote_host, entry.forge, &entry.web_host)?;
        }
        let tea_logins = config
            .tea_logins
            .into_iter()
            .map(|(k, v)| Ok((crate::remote::authority(&k)?, v)))
            .collect::<Result<_>>()?;
        let gitea_write = config
            .gitea_write
            .into_iter()
            .map(|(k, v)| Ok((crate::remote::authority(&k)?, v)))
            .collect::<Result<_>>()?;
        let tools = Tools {
            git: config.git,
            gh: config.gh,
            glab: config.glab,
            tea: config.tea,
            curl: config.curl,
            env: config.env,
            tea_logins,
            gitea_write,
        };
        let client = ForgeClient::new(tools, hosts)
            .with_timeout(Duration::from_millis(timeout))
            .with_writes(config.allow_writes);
        Ok(Self {
            client,
            configuration: Arc::new(()),
            network: config.allow_network,
            writes: config.allow_writes,
        })
    }

    fn set_github_facts(status: &mut Value, facts: Option<Value>) {
        let mut facts = facts.unwrap_or_else(crate::github_facts::github_merge_facts_defaults);
        status["github"] = facts.clone();
        facts["forge"] = json!("github");
        status["forgeSpecific"] = facts;
    }

    pub fn hide_merge_actions(status: &mut Value) {
        if status["forge"] == "github" {
            Self::set_github_facts(status, None);
        }
    }

    pub fn web_repository(&self, origin: &str) -> Option<Repository> {
        self.client.parse_remote(origin).ok()
    }

    /// Return the validated Git executable so workspace transfers use the
    /// same tool that was used to inspect the checkout.
    pub fn git_executable(&self) -> Option<&Path> {
        self.client.tools.git.as_deref()
    }

    pub fn repository_search_enabled(&self) -> bool {
        self.network && self.client.tools.gh.is_some()
    }

    pub async fn github_repositories(
        &self,
        cwd: &Path,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Value>, crate::RepositorySearchError> {
        if !self.network {
            return Err(crate::RepositorySearchError::Disabled);
        }
        crate::repository_search::search(&self.client, cwd, query, limit).await
    }

    /// Only the host's configured Git may choose a transfer endpoint. The
    /// workspace layer independently checks this against the effective URL.
    pub async fn transfer_origin(&self, cwd: &Path) -> Result<(String, Repository)> {
        self.transfer_remote_url(cwd, "origin").await
    }

    /// Preserve origin as the default. A different name is eligible only when
    /// it is the sole configured remote, and its URL passes the same forge policy.
    pub async fn branch_transfer_remote(&self, cwd: &Path) -> Result<(String, String, Repository)> {
        if let Ok((url, repo)) = self.transfer_origin(cwd).await {
            return Ok(("origin".into(), url, repo));
        }
        ensure!(
            self.network && cwd.is_absolute(),
            "Forge networking is unavailable"
        );
        let git = self
            .client
            .tools
            .git
            .as_deref()
            .context("No configured Git")?;
        let remotes = self
            .client
            .command(git, cwd, crate::strings(["remote"]), None)
            .await?;
        ensure!(remotes.status.success(), "Git remotes are unavailable");
        let names = std::str::from_utf8(&remotes.stdout)?
            .lines()
            .collect::<Vec<_>>();
        let [name] = names.as_slice() else {
            anyhow::bail!("Expected one configured remote");
        };
        ensure!(
            name.len() <= 64
                && name
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b)),
            "Invalid Git remote name"
        );
        let name = *name;
        let (url, repo) = self.transfer_remote_url(cwd, name).await?;
        Ok((name.into(), url, repo))
    }

    async fn transfer_remote_url(&self, cwd: &Path, name: &str) -> Result<(String, Repository)> {
        ensure!(
            self.network && cwd.is_absolute(),
            "Forge networking is unavailable"
        );
        let git = self
            .client
            .tools
            .git
            .as_deref()
            .context("No configured Git")?;
        let result = self
            .client
            .command(
                git,
                cwd,
                crate::strings([
                    "config",
                    "--local",
                    "--get-all",
                    &format!("remote.{name}.url"),
                ]),
                None,
            )
            .await?;
        ensure!(result.status.success(), "Origin unavailable");
        let raw = std::str::from_utf8(&result.stdout)?;
        let url = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        let repo = self.client.parse_remote(url)?;
        Ok((url.to_owned(), repo))
    }

    pub async fn watch_repository(&self, cwd: &Path) -> Result<Repository> {
        self.client
            .discover(cwd)
            .await?
            .context("no configured forge remote for this workspace")
    }
    pub fn same_configuration(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.configuration, &other.configuration)
    }
    pub fn watch_enabled(&self) -> bool {
        self.network
    }
    /// Keep the configuration identity for delivery checks without discovering
    /// a parent repository on behalf of a subfolder or plain directory.
    pub fn without_remote(mut self) -> Self {
        self.network = false;
        self.writes = false;
        self
    }
    pub async fn watch_snapshot(
        &self,
        repo: &Repository,
        cwd: &Path,
        number: u64,
    ) -> Result<crate::WatchSnapshot> {
        ensure!(self.network, "forge network access is disabled");
        self.client.watch_snapshot(repo, cwd, number).await
    }

    pub fn handles_wire(message_type: &str) -> bool {
        matches!(
            message_type,
            "checkout_pr_status_request"
                | "pull_request_timeline_request"
                | "forge.search.request"
                | "github_search_request"
                | "checkout.forge.get_check_details.request"
                | "checkout.github.get_check_details.request"
        )
    }

    pub fn rpc_access(action: &str) -> Option<ForgeAccess> {
        match action {
            "forge.list" | "forge.current" | "forge.inspect" => Some(ForgeAccess::Read),
            "forge.edit" | "forge.close" | "forge.reopen" => Some(ForgeAccess::Write),
            _ => None,
        }
    }

    /// The host resolves and authorizes the registered cwd. Neither the
    /// incoming cwd nor owner/name fields can change the command's target.
    pub async fn handle_wire(&self, cwd: &Path, inner: &Value) -> Result<Option<Value>> {
        let Some(kind) = inner["type"]
            .as_str()
            .filter(|kind| Self::handles_wire(kind))
        else {
            return Ok(None);
        };
        ensure!(
            cwd.is_absolute(),
            "forge requires a registered absolute working directory"
        );
        let request_id = inner["requestId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)
            .context("forge request ID is required")?;
        let legacy = kind == "github_search_request";
        let reply_type = match kind {
            "checkout_pr_status_request" => "checkout_pr_status_response",
            "pull_request_timeline_request" => "pull_request_timeline_response",
            "forge.search.request" => "forge.search.response",
            "github_search_request" => "github_search_response",
            "checkout.forge.get_check_details.request" => {
                "checkout.forge.get_check_details.response"
            }
            "checkout.github.get_check_details.request" => {
                "checkout.github.get_check_details.response"
            }
            _ => unreachable!(),
        };
        let relation = if self.network {
            self.client.discover(cwd).await
        } else {
            Ok(None)
        };
        let git_failure = relation.is_err();
        let repository = relation.ok().flatten();
        let auth = if let Some(repo) = &repository {
            auth_name(self.client.auth_state(repo, cwd).await)
        } else if git_failure {
            "error"
        } else {
            "no_remote"
        };
        let connected = auth == "authenticated";
        let status_error = if git_failure {
            Some(checkout_error(
                "UNKNOWN",
                "Could not resolve the registered checkout's forge",
            ))
        } else {
            None
        };
        let access_error = if !self.network {
            "Forge network access is disabled"
        } else if git_failure {
            "Could not resolve the registered checkout's forge"
        } else if repository.is_none() {
            "No configured forge remote for this workspace"
        } else {
            "Configured forge tool is not authenticated"
        };
        let payload = match kind {
            "checkout_pr_status_request" => {
                let attempt = match repository.as_ref() {
                    Some(repo) if connected => self.client.current(repo, cwd).await,
                    _ => Ok(None),
                };
                let (status, error) = match attempt {
                    Ok(Some(item)) => {
                        let repo = repository.as_ref().expect("status has repo");
                        let facts = if self.writes && repo.forge() == Forge::Github {
                            self.client.github_merge_facts(repo, cwd, &item).await.ok()
                        } else {
                            None
                        };
                        let mut value = status_value(item, repo);
                        if repo.forge() == Forge::Github {
                            Self::set_github_facts(&mut value, facts);
                        }
                        (Some(value), status_error)
                    }
                    Ok(None) => (None, status_error),
                    Err(_) => (
                        None,
                        Some(checkout_error(
                            "UNKNOWN",
                            "Could not read change request status",
                        )),
                    ),
                };
                json!({"cwd":cwd,"status":status,"githubFeaturesEnabled":connected || auth=="error",
                    "authState":auth,"forge":repository.as_ref().map(Repository::forge),"error":error,"requestId":request_id})
            }
            "forge.search.request" | "github_search_request" => {
                let result = match repository.as_ref() {
                    Some(repo) if connected && (!legacy || repo.forge() == Forge::Github) => {
                        read::search(&self.client, repo, cwd, inner, legacy).await
                    }
                    _ => Ok(Vec::new()),
                };
                let (items, error) = match result {
                    Ok(items) => (items, None),
                    Err(err) => (Vec::new(), Some(err.to_string())),
                };
                let features = connected
                    && (!legacy
                        || repository
                            .as_ref()
                            .is_some_and(|r| r.forge() == Forge::Github));
                let mut payload =
                    json!({"items":items,"authState":auth,"error":error,"requestId":request_id});
                if legacy {
                    payload["featuresEnabled"] = json!(features);
                    payload["githubFeaturesEnabled"] = json!(features);
                    if !features && connected {
                        payload["authState"] = json!("no_remote");
                    }
                }
                payload
            }
            "pull_request_timeline_request" => {
                let number = inner["prNumber"].as_u64().filter(|n| *n > 0);
                let matches = repository
                    .as_ref()
                    .is_some_and(|repo| matches_target(repo, inner));
                let result = if let (Some(repo), Some(number)) =
                    (repository.as_ref().filter(|_| connected && matches), number)
                {
                    read::timeline(&self.client, repo, cwd, number).await
                } else {
                    Err(anyhow::anyhow!(access_error))
                };
                match result {
                    Ok((items, truncated)) => {
                        json!({"cwd":cwd,"prNumber":number,"items":items,"truncated":truncated,
                        "error":null,"requestId":request_id})
                    }
                    Err(_) => json!({"cwd":cwd,"prNumber":number,"items":[],"truncated":false,
                        "error":{"kind":if connected && matches {"unknown"} else {"forbidden"},
                        "message":if connected && !matches {"Change request belongs to a different repository"}
                            else if connected {"Could not read change request timeline"} else {access_error}},"requestId":request_id}),
                }
            }
            _ => {
                let result = if let Some(repo) = repository.as_ref().filter(|_| connected) {
                    if matches_target(repo, inner)
                        && (kind != "checkout.github.get_check_details.request"
                            || repo.forge() == Forge::Github)
                    {
                        read::check_details(&self.client, repo, cwd, inner).await
                    } else {
                        Err(anyhow::anyhow!(
                            "Check belongs to a different repository or forge"
                        ))
                    }
                } else {
                    Err(anyhow::anyhow!(access_error))
                };
                match result {
                    Ok(details) => {
                        json!({"cwd":cwd,"success":true,"details":details,"error":null,"requestId":request_id})
                    }
                    Err(err) => {
                        json!({"cwd":cwd,"success":false,"details":null,"error":checkout_error(
                        if connected {"UNKNOWN"}else{"NOT_ALLOWED"},&err.to_string()),"requestId":request_id})
                    }
                }
            }
        };
        let mut payload = payload;
        if kind == "checkout_pr_status_request" && payload["forge"].is_null() {
            payload
                .as_object_mut()
                .expect("object payload")
                .remove("forge");
        }
        Ok(Some(
            json!({"type":"session","message":{"type":reply_type,"payload":payload}}),
        ))
    }

    /// Writes require both operator opt-in and the caller's workspace grant.
    pub async fn rpc(
        &self,
        cwd: &Path,
        action: &str,
        args: &Value,
        can_write: bool,
    ) -> Result<Value> {
        let access = Self::rpc_access(action).context("unknown forge operation")?;
        ensure!(
            cwd.is_absolute(),
            "forge requires a registered absolute working directory"
        );
        ensure!(self.network, "forge network access is disabled");
        if access == ForgeAccess::Write {
            ensure!(self.writes && can_write, "forge writes are not authorized");
        }
        let repo = self
            .client
            .discover(cwd)
            .await?
            .context("no configured forge remote for this workspace")?;
        match action {
            "forge.list" => {
                let args: ListArgs = serde_json::from_value(args.clone())?;
                let items = self
                    .client
                    .list(
                        &repo,
                        cwd,
                        args.state.unwrap_or(State::Open),
                        args.limit.unwrap_or(30),
                    )
                    .await?;
                Ok(json!({"repository":repo,"items":items}))
            }
            "forge.current" => {
                let _: Empty = serde_json::from_value(args.clone())?;
                Ok(
                    json!({"repository":repo,"status":self.client.current(&repo,cwd).await?.map(|v|status_value(v,&repo))}),
                )
            }
            "forge.inspect" => {
                let args: Number = serde_json::from_value(args.clone())?;
                Ok(status_value(
                    self.client.inspect(&repo, cwd, args.number).await?,
                    &repo,
                ))
            }
            "forge.edit" => {
                let args: Edit = serde_json::from_value(args.clone())?;
                self.client
                    .edit(
                        &repo,
                        cwd,
                        args.number,
                        &MetadataEdit {
                            title: args.title,
                            body: args.body,
                        },
                    )
                    .await?;
                Ok(json!({"updated":true,"number":args.number}))
            }
            "forge.close" | "forge.reopen" => {
                let args: Number = serde_json::from_value(args.clone())?;
                let choice = if action == "forge.close" {
                    SafeAction::Close
                } else {
                    SafeAction::Reopen
                };
                self.client.act(&repo, cwd, args.number, choice).await?;
                Ok(json!({"updated":true,"number":args.number}))
            }
            _ => unreachable!(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Number {
    number: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    state: Option<State>,
    limit: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    number: u64,
    title: Option<String>,
    body: Option<String>,
}

fn auth_name(auth: AuthState) -> &'static str {
    match auth {
        AuthState::Authenticated => "authenticated",
        AuthState::Unauthenticated => "unauthenticated",
        AuthState::CliMissing => "cli_missing",
        AuthState::Error => "error",
    }
}

fn checkout_error(code: &str, message: &str) -> Value {
    json!({"code":code,"message":message})
}

fn status_value(status: crate::ChangeRequest, repo: &Repository) -> Value {
    let mut value = json!(status);
    value["repositoryHost"] = json!(repo.host());
    if let Some((owner, name)) = repo.project_path().rsplit_once('/') {
        value["repoOwner"] = json!(owner);
        value["repoName"] = json!(name);
    }
    value
}

fn matches_target(repo: &Repository, message: &Value) -> bool {
    let Some((owner, name)) = repo.project_path().rsplit_once('/') else {
        return false;
    };
    [("repoOwner", owner), ("repoName", name)]
        .into_iter()
        .all(|(key, expected)| {
            message.get(key).is_none_or(|actual| {
                actual.as_str().is_some_and(|v| {
                    if repo.forge() == Forge::Github {
                        v.eq_ignore_ascii_case(expected)
                    } else {
                        v == expected
                    }
                })
            })
        })
}
