use super::ForgeBridge;
use crate::{Forge, ForgeClient, Repository, strings};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use url::Url;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    #[serde(rename = "type")]
    kind: RequestKind,
    cwd: String,
    request_id: String,
    #[serde(default, deserialize_with = "optional_string")]
    title: Option<String>,
    #[serde(default, deserialize_with = "optional_string")]
    body: Option<String>,
    #[serde(default, deserialize_with = "optional_string")]
    base_ref: Option<String>,
}

#[derive(Deserialize)]
enum RequestKind {
    #[serde(rename = "checkout_pr_create_request")]
    Create,
}

fn optional_string<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

#[derive(PartialEq, Eq)]
struct Ref {
    name: String,
    sha: String,
}

enum Base {
    Explicit(String),
    Default,
}

#[derive(Deserialize)]
struct RepoIdentity {
    id: u64,
    full_name: String,
}

impl RepoIdentity {
    fn matches(&self, other: &Self) -> bool {
        self.id == other.id && self.full_name.eq_ignore_ascii_case(&other.full_name)
    }
}

struct Target {
    repository: Repository,
    identity: RepoIdentity,
    head: Ref,
    base: Ref,
}

/// The checked target and metadata for one pull request creation.
pub struct PreparedCreate {
    cwd: PathBuf,
    configuration: Arc<()>,
    target: Target,
    base: Base,
    title: String,
    body: String,
    attempted: AtomicBool,
}

impl PreparedCreate {
    /// Return only target facts for authorization and receipts.
    pub fn identity(&self) -> Value {
        let target = &self.target;
        json!({
            "operation": "create",
            "forge": "github",
            "host": target.repository.host(),
            "repository": target.identity.full_name.to_ascii_lowercase(),
            "repositoryId": target.identity.id,
            "headRef": target.head.name,
            "headSha": target.head.sha,
            "baseRef": target.base.name,
            "baseSha": target.base.sha,
        })
    }
}

#[derive(Debug)]
pub struct CreatedPull {
    pub number: u64,
    pub url: String,
}

/// Creation was attempted, but GitHub did not acknowledge a verifiable result.
#[derive(Debug)]
pub struct CreateOutcomeUnknown;

impl fmt::Display for CreateOutcomeUnknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GitHub pull request creation outcome is unknown; verify provider state before retrying")
    }
}

impl std::error::Error for CreateOutcomeUnknown {}

impl ForgeBridge {
    pub async fn prepare_create(
        &self,
        cwd: &Path,
        request: &Value,
        managed_base: Option<&str>,
    ) -> Result<PreparedCreate> {
        self.check_create_access(cwd)?;
        let Request {
            kind: RequestKind::Create,
            cwd: wire_cwd,
            request_id,
            title,
            body,
            base_ref,
        } = serde_json::from_value(request.clone())
            .map_err(|_| anyhow::anyhow!("invalid forge pull request creation request"))?;
        ensure!(
            wire_cwd.len() <= 4096
                && Path::new(&wire_cwd).is_absolute()
                && !wire_cwd.chars().any(char::is_control),
            "invalid forge request working directory"
        );
        ensure!(
            !request_id.trim().is_empty()
                && request_id.len() <= 512
                && !request_id.chars().any(char::is_control),
            "invalid forge request ID"
        );
        let title = title.unwrap_or_default();
        ensure!(
            title.len() <= 256 && !title.chars().any(char::is_control),
            "invalid pull request title"
        );
        let body = body.unwrap_or_default();
        ensure!(
            body.len() <= 32 * 1024
                && !body
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
            "invalid pull request body"
        );
        let base = match base_ref.as_deref().or(managed_base) {
            Some(reference) => Base::Explicit(parse_base(reference)?.to_owned()),
            None => Base::Default,
        };
        let target = self.client.create_target(cwd, &base).await?;
        let title = match title.trim() {
            "" => target.head.name.clone(),
            title => title.to_owned(),
        };
        Ok(PreparedCreate {
            cwd: cwd.to_path_buf(),
            configuration: Arc::clone(&self.configuration),
            target,
            base,
            title,
            body,
            attempted: AtomicBool::new(false),
        })
    }

    /// Refresh the target before the host's final authorization check.
    pub async fn recheck_create(&self, cwd: &Path, prepared: &PreparedCreate) -> Result<()> {
        self.check_create_binding(cwd, prepared)?;
        let before = &prepared.target;
        let after = self.client.create_target(cwd, &prepared.base).await?;
        ensure!(
            before.repository.host() == after.repository.host()
                && before.identity.matches(&after.identity)
                && before.head == after.head
                && before.base == after.base,
            "GitHub creation target changed since preparation"
        );
        Ok(())
    }

    /// Issue exactly one request with the prepared fields after host authorization.
    pub async fn execute_create(
        &self,
        cwd: &Path,
        prepared: &PreparedCreate,
    ) -> Result<CreatedPull> {
        self.check_create_binding(cwd, prepared)?;
        ensure!(
            !prepared.attempted.swap(true, Ordering::AcqRel),
            "prepared GitHub creation has already been attempted"
        );
        self.client.apply_create(cwd, prepared).await
    }

    fn check_create_access(&self, cwd: &Path) -> Result<()> {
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

    fn check_create_binding(&self, cwd: &Path, prepared: &PreparedCreate) -> Result<()> {
        self.check_create_access(cwd)?;
        ensure!(
            Arc::ptr_eq(&self.configuration, &prepared.configuration) && cwd == prepared.cwd,
            "prepared GitHub creation belongs to another forge configuration or checkout"
        );
        ensure!(
            !prepared.attempted.load(Ordering::Acquire),
            "prepared GitHub creation has already been attempted"
        );
        Ok(())
    }
}

impl ForgeClient {
    async fn create_target(&self, cwd: &Path, base: &Base) -> Result<Target> {
        let origin = self
            .git_create_fact(
                cwd,
                &["config", "--local", "--get-all", "remote.origin.url"],
            )
            .await?;
        ensure!(
            !origin.is_empty() && !origin.contains(['\r', '\n']),
            "Git origin is ambiguous"
        );
        let repository = self
            .parse_remote(&origin)
            .map_err(|_| anyhow::anyhow!("Git origin is not a configured forge repository"))?;
        ensure!(
            repository.forge() == Forge::Github,
            "pull request creation is supported on GitHub only"
        );

        let name = self
            .git_create_fact(cwd, &["branch", "--show-current"])
            .await?;
        ensure!(valid_branch(&name), "a named local branch is required");
        let sha = self
            .git_create_fact(cwd, &["rev-parse", "--verify", "HEAD"])
            .await?;
        ensure!(valid_sha(&sha), "invalid GitHub checkout head SHA");
        let head = Ref { name, sha };

        let path = format!("repos/{}", repository.project_path());
        let data = self.get(&repository, cwd, &path).await?;
        let info: RepoInfo = serde_json::from_value(data)
            .map_err(|_| anyhow::anyhow!("invalid GitHub repository identity"))?;
        ensure!(
            info.identity.id > 0
                && info
                    .identity
                    .full_name
                    .eq_ignore_ascii_case(repository.project_path()),
            "GitHub repository does not match Git origin"
        );
        let base_name = match base {
            Base::Explicit(name) => name,
            Base::Default => info
                .default_branch
                .as_ref()
                .filter(|name| valid_branch(name))
                .context("GitHub repository did not return a valid default branch")?,
        };
        ensure!(
            base_name != &head.name,
            "pull request base and head branches must differ"
        );

        let remote_head = self.create_branch_sha(cwd, &repository, &head.name).await
            .context("could not verify the local branch on GitHub; push it explicitly before creating a pull request")?;
        ensure!(
            remote_head == head.sha,
            "GitHub branch is not at the local HEAD; push it explicitly before creating a pull request"
        );
        let base_sha = self
            .create_branch_sha(cwd, &repository, base_name)
            .await
            .context("could not verify the GitHub base branch")?;
        Ok(Target {
            repository,
            identity: info.identity,
            head,
            base: Ref {
                name: base_name.to_owned(),
                sha: base_sha,
            },
        })
    }

    async fn git_create_fact(&self, cwd: &Path, args: &[&str]) -> Result<String> {
        let git = self
            .tools
            .git
            .as_deref()
            .context("git executable is not configured")?;
        let output = self
            .command(
                git,
                cwd,
                args.iter().map(|arg| (*arg).to_owned()).collect(),
                None,
            )
            .await?;
        ensure!(
            output.status.success(),
            "could not resolve local Git checkout"
        );
        let mut text = String::from_utf8(output.stdout)
            .map_err(|_| anyhow::anyhow!("local Git checkout facts are not valid text"))?;
        if text.ends_with('\n') {
            text.pop();
            if text.ends_with('\r') {
                text.pop();
            }
        }
        Ok(text)
    }

    async fn create_branch_sha(
        &self,
        cwd: &Path,
        repository: &Repository,
        branch: &str,
    ) -> Result<String> {
        let encoded: String = url::form_urlencoded::byte_serialize(branch.as_bytes()).collect();
        let path = format!("repos/{}/branches/{encoded}", repository.project_path());
        let data = self.get(repository, cwd, &path).await?;
        ensure!(data["name"] == branch, "GitHub returned a different branch");
        let sha = data["commit"]["sha"]
            .as_str()
            .filter(|sha| valid_sha(sha))
            .context("GitHub did not return a valid branch SHA")?;
        Ok(sha.to_owned())
    }

    async fn apply_create(&self, cwd: &Path, prepared: &PreparedCreate) -> Result<CreatedPull> {
        let target = &prepared.target;
        let payload = serde_json::to_vec(&json!({
            "head": target.head.name,
            "base": target.base.name,
            "title": prepared.title,
            "body": prepared.body,
        }))?;
        let endpoint = format!("repos/{}/pulls", target.repository.project_path());
        let args = strings([
            "api",
            "--hostname",
            target.repository.host(),
            "--method",
            "POST",
            "--input",
            "-",
            &endpoint,
        ]);
        let reply = self
            .checked_json(Forge::Github, cwd, args, Some(&payload))
            .await
            .map_err(|_| CreateOutcomeUnknown)?;
        created_pull(reply, target).ok_or_else(|| CreateOutcomeUnknown.into())
    }
}

#[derive(Deserialize)]
struct RepoInfo {
    #[serde(flatten)]
    identity: RepoIdentity,
    default_branch: Option<String>,
}

#[derive(Deserialize)]
struct CreatedResponse {
    number: u64,
    html_url: String,
    state: String,
    head: ResponseRef,
    base: ResponseRef,
}

#[derive(Deserialize)]
struct ResponseRef {
    #[serde(rename = "ref")]
    name: String,
    sha: String,
    repo: RepoIdentity,
}

impl ResponseRef {
    fn matches(&self, reference: &Ref, repo: &RepoIdentity) -> bool {
        self.name == reference.name && self.sha == reference.sha && self.repo.matches(repo)
    }
}

fn created_pull(reply: Value, target: &Target) -> Option<CreatedPull> {
    let reply: CreatedResponse = serde_json::from_value(reply).ok()?;
    if reply.number == 0
        || reply.state != "open"
        || !reply.head.matches(&target.head, &target.identity)
        || !reply.base.matches(&target.base, &target.identity)
    {
        return None;
    }
    let canonical = format!(
        "https://{}/{}/pull/{}",
        target.repository.host(),
        target.identity.full_name,
        reply.number,
    );
    if !reply.html_url.eq_ignore_ascii_case(&canonical) {
        return None;
    }
    // Preserve the configured host and validated repository slug, never an arbitrary URL.
    let url = Url::parse(&canonical).ok()?.into();
    Some(CreatedPull {
        number: reply.number,
        url,
    })
}

fn parse_base(reference: &str) -> Result<&str> {
    let branch = if let Some(branch) = reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/remotes/origin/"))
    {
        branch
    } else {
        ensure!(
            !reference.starts_with("refs/") && !reference.starts_with("origin/"),
            "use an exact local branch or origin branch as the pull request base"
        );
        reference
    };
    ensure!(valid_branch(branch), "invalid pull request base branch");
    Ok(branch)
}

fn valid_branch(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && !name.starts_with('-')
        && !matches!(
            name,
            "HEAD"
                | "FETCH_HEAD"
                | "ORIG_HEAD"
                | "MERGE_HEAD"
                | "CHERRY_PICK_HEAD"
                | "REBASE_HEAD"
                | "@"
        )
        && !((name.len() == 40 || name.len() == 64) && name.bytes().all(|b| b.is_ascii_hexdigit()))
        && !name.contains("..")
        && !name.contains("@{")
        && !name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
        && !name.ends_with('.')
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

fn valid_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) && sha.bytes().any(|b| b != b'0')
}
