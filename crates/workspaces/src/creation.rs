//! Local Git worktree creation. The host owns repository authorization and workspace records.

use crate::{
    change_request::{ChangeRequest, CheckoutSource},
    config::{self, AutomationTrust},
    git,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex as SyncMutex},
};
use tokio::{fs, io::AsyncWriteExt, sync::Mutex};

static PREPARE: Mutex<()> = Mutex::const_new(());
static ACTIVE_SETUP: LazyLock<SyncMutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);
const MAX_RECORD: u64 = 64 * 1024;
const SETUP_LOG_BYTES: usize = 3072;
const SETUP_LOG_COMMANDS: usize = 16;
const TRUST_REQUIRED: &str = "Worktree setup requires a trusted repository";
const SETUP_INTERRUPTED: &str =
    "Worktree setup was interrupted; inspect the checkout before running setup manually";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSource {
    kind: WorktreeKind,
    pub cwd: Option<PathBuf>,
    pub project_id: Option<String>,
    pub action: Option<WorktreeAction>,
    pub ref_name: Option<String>,
    pub base_branch: Option<String>,
    pub branch_name: Option<String>,
    pub worktree_slug: Option<String>,
    checkout_source: Option<CheckoutSource>,
    github_pr_number: Option<u64>,
    #[serde(skip)]
    approved_https_origin: Option<String>,
}

impl WorktreeSource {
    pub fn with_approved_https_origin(mut self, url: String) -> Result<Self> {
        ensure!(
            self.is_change_request() && url.starts_with("https://"),
            "Invalid approved change-request origin"
        );
        self.approved_https_origin = Some(url);
        Ok(self)
    }

    pub fn is_change_request(&self) -> bool {
        self.checkout_source.is_some() || self.github_pr_number.is_some()
    }

    fn change_request(&self) -> Result<Option<ChangeRequest<'_>>> {
        match (&self.checkout_source, self.github_pr_number) {
            (None, None) => Ok(None),
            (Some(source), None) => Ok(Some(source.request()?)),
            (None, Some(number)) => Ok(Some(ChangeRequest::legacy_github(number)?)),
            (Some(_), Some(_)) => bail!("Use only one change request checkout source"),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum WorktreeKind {
    Worktree,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeAction {
    BranchOff,
    Checkout,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SetupState {
    Running,
    Completed,
    Failed { error: String },
    Blocked { reason: String },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct PreparedWorktree {
    pub path: PathBuf,
    pub branch: String,
    pub base_ref: String,
    pub setup: SetupState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_commands: Vec<Value>,
}

#[derive(Deserialize, Serialize)]
struct Record {
    repo: PathBuf,
    source: WorktreeSource,
    worktree: PreparedWorktree,
    checkout_ready: bool,
    creation_error: Option<String>,
}

/// Prepare a worktree under a host-owned directory. The same stable workspace ID
/// returns its original result and does not run setup twice. Use a distinct ID
/// for a new creation request. The host must keep this directory out of client
/// workspace grants and grant the individual resulting checkouts.
pub async fn prepare_worktree(
    repo_root: &Path,
    worktrees_dir: &Path,
    workspace_id: &str,
    source: &WorktreeSource,
    trusted: bool,
) -> Result<PreparedWorktree> {
    validate_source(source)?;
    let change_request = source.change_request()?;
    let repo = verified_dir(repo_root).await?;
    let parent = verified_dir(worktrees_dir).await?;
    ensure!(
        parent != repo && !repo.starts_with(&parent) && !parent.starts_with(repo.join(".git")),
        "Invalid managed worktree directory"
    );
    git::check_checkout(&repo, &[]).await?;
    if let Some(cwd) = &source.cwd {
        let cwd = verified_dir(cwd).await?;
        if cwd != repo {
            git::check_checkout(&cwd, &[]).await?;
            ensure!(
                common_dir(&cwd).await? == common_dir(&repo).await?,
                "Worktree source is outside the registered repository"
            );
        }
    }
    let lock = PREPARE.lock().await;
    let file = record_path(&parent, workspace_id, true).await?;
    let mut journal_source = source.clone();
    journal_source.approved_https_origin = None;
    if let Some(record) = load(&file).await? {
        ensure!(
            record.repo == repo && record.source == journal_source,
            "Workspace creation ID is already bound to a different request"
        );
        return existing(&parent, &file, record).await;
    }
    git::reject_external_filters(&repo).await?;
    let (worktree, target, create_branch) = match change_request {
        Some(request) => plan_change_request(&repo, &parent, source, request).await?,
        None => plan(&repo, &parent, source).await?,
    };
    let mut record = Record {
        repo: repo.clone(),
        source: journal_source,
        worktree,
        checkout_ready: false,
        creation_error: None,
    };
    save(&file, &record).await?;
    let created = async {
        // Reserve exactly the empty directory passed to Git; never use --force.
        fs::create_dir(&record.worktree.path)
            .await
            .context("Reserve worktree destination")?;
        git::add_worktree(
            &repo,
            &record.worktree.path,
            create_branch.then_some(record.worktree.branch.as_str()),
            Some(&target),
            source.is_change_request(),
            true,
        )
        .await?;
        git::check_checkout(&record.worktree.path, &[]).await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = created {
        record.creation_error = Some(error.to_string());
        save(&file, &record).await?;
        return Err(error.context("Create Git worktree"));
    }
    record.checkout_ready = true;
    if source.is_change_request() {
        save(&file, &record).await?;
        return Ok(record.worktree);
    }
    let active = ActiveSetup::new(&file)?;
    save(&file, &record).await?;
    drop(lock);

    let mut latest = Vec::new();
    let setup = run_setup(&repo, &record.worktree.path, trusted, true, |commands| {
        latest = commands.to_vec();
    })
    .await;
    record.worktree.setup_commands = latest;
    finish_setup(&file, record, active, setup).await
}

/// Reserve the first trusted setup of a managed checkout that was blocked for lack of trust.
/// The caller must authorize setup for this exact repository and checkout before reserving.
/// A dropped reservation is treated as interrupted, and cannot be reserved again.
pub async fn reserve_blocked_setup(
    worktrees_dir: &Path,
    workspace_id: &str,
    expected_repo: &Path,
    expected_path: &Path,
) -> Result<Option<ReservedSetup>> {
    reserve_setup(
        worktrees_dir,
        workspace_id,
        expected_repo,
        expected_path,
        None,
    )
    .await
}

/// Explicit local review is separate from ordinary worktree trust. The host
/// must authorize both paths and supply the commit from its checkout record.
pub async fn reserve_reviewed_setup(
    worktrees_dir: &Path,
    workspace_id: &str,
    expected_repo: &Path,
    expected_path: &Path,
    reviewed_head: &str,
) -> Result<Option<ReservedSetup>> {
    reserve_setup(
        worktrees_dir,
        workspace_id,
        expected_repo,
        expected_path,
        Some(reviewed_head),
    )
    .await
}

async fn reserve_setup(
    worktrees_dir: &Path,
    workspace_id: &str,
    expected_repo: &Path,
    expected_path: &Path,
    reviewed_head: Option<&str>,
) -> Result<Option<ReservedSetup>> {
    let parent = verified_dir(worktrees_dir).await?;
    let _lock = PREPARE.lock().await;
    let file = record_path(&parent, workspace_id, false).await?;
    let mut record = load(&file)
        .await?
        .context("Worktree creation record missing")?;
    ensure!(
        record.repo == expected_repo
            && record.worktree.path == expected_path
            && expected_repo != expected_path,
        "Worktree identity changed"
    );
    let review = record.source.is_change_request();
    if review {
        ensure!(
            reviewed_head == Some(record.worktree.base_ref.as_str()),
            "Explicit review required for this change request checkout"
        );
    } else {
        ensure!(
            reviewed_head.is_none(),
            "Expected a change request checkout"
        );
    }
    ensure_checkout_ready(&record)?;
    match &record.worktree.setup {
        SetupState::Completed => return Ok(None),
        SetupState::Running if setup_active(&file) => return Ok(None),
        SetupState::Running => bail!("{SETUP_INTERRUPTED}"),
        SetupState::Failed { error } => bail!("Worktree setup previously failed: {error}"),
        SetupState::Blocked { reason } => ensure!(
            review || reason == TRUST_REQUIRED,
            "Worktree setup is blocked for a reason other than trust"
        ),
    }
    verify_setup_checkout(&parent, &record).await?;
    let active = ActiveSetup::new(&file)?;
    record.worktree.setup = SetupState::Running;
    save(&file, &record).await?;
    Ok(Some(ReservedSetup {
        file,
        parent,
        record,
        active,
    }))
}

/// The one-shot permit to run setup that was previously blocked for lack of trust.
#[must_use = "a reservation must be run to complete worktree setup"]
pub struct ReservedSetup {
    file: PathBuf,
    parent: PathBuf,
    record: Record,
    active: ActiveSetup,
}

impl ReservedSetup {
    pub async fn run(self) -> Result<PreparedWorktree> {
        self.run_observed(|_| {}).await
    }

    pub async fn run_observed(
        mut self,
        mut observe: impl FnMut(&[Value]) + Send,
    ) -> Result<PreparedWorktree> {
        let setup = async {
            verify_setup_checkout(&self.parent, &self.record).await?;
            let mut latest = Vec::new();
            let setup = run_setup(
                &self.record.repo,
                &self.record.worktree.path,
                true,
                !self.record.source.is_change_request(),
                |commands| {
                    latest = commands.to_vec();
                    observe(commands);
                },
            )
            .await;
            Ok::<_, anyhow::Error>((setup, latest))
        }
        .await;
        let result = match setup {
            Ok((result, latest)) => {
                self.record.worktree.setup_commands = latest;
                result
            }
            Err(error) => Err(error),
        };
        finish_setup(&self.file, self.record, self.active, result).await
    }
}

async fn finish_setup(
    file: &Path,
    mut record: Record,
    active: ActiveSetup,
    setup: Result<SetupState>,
) -> Result<PreparedWorktree> {
    record.worktree.setup = setup.unwrap_or_else(|error| SetupState::Failed {
        error: format!("{error:#}"),
    });
    let _lock = PREPARE.lock().await;
    let saved = save(file, &record).await;
    drop(active);
    saved?;
    Ok(record.worktree)
}

/// Read setup status without creating a checkout or re-running a command.
pub async fn worktree_setup(
    worktrees_dir: &Path,
    workspace_id: &str,
) -> Result<Option<PreparedWorktree>> {
    let parent = verified_dir(worktrees_dir).await?;
    let file = record_path(&parent, workspace_id, false).await?;
    match load(&file).await? {
        Some(record) if record.checkout_ready => Ok(Some(existing(&parent, &file, record).await?)),
        _ => Ok(None),
    }
}

/// Recover the original path from an already published creation record.
/// The caller must verify the linked checkout before acting on it.
pub async fn recorded_worktree_path(
    worktrees_dir: &Path,
    workspace_id: &str,
) -> Result<Option<PathBuf>> {
    let parent = verified_dir(worktrees_dir).await?;
    let file = record_path(&parent, workspace_id, false).await?;
    Ok(load(&file)
        .await?
        .filter(|record| record.checkout_ready)
        .map(|record| record.worktree.path))
}

struct ActiveSetup(PathBuf);

impl ActiveSetup {
    fn new(path: &Path) -> Result<Self> {
        let inserted = ACTIVE_SETUP
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.to_owned());
        ensure!(inserted, "Worktree setup is already active");
        Ok(Self(path.to_owned()))
    }
}

impl Drop for ActiveSetup {
    fn drop(&mut self) {
        ACTIVE_SETUP
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

fn setup_active(file: &Path) -> bool {
    ACTIVE_SETUP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(file)
}

fn ensure_checkout_ready(record: &Record) -> Result<()> {
    if let Some(error) = &record.creation_error {
        bail!("Worktree creation previously failed: {error}");
    }
    ensure!(
        record.checkout_ready,
        "Worktree creation is in progress or was interrupted; inspect the destination before retrying"
    );
    Ok(())
}

async fn verify_recorded_checkout(parent: &Path, record: &Record) -> Result<()> {
    ensure!(
        record.worktree.path.parent() == Some(parent),
        "Invalid recorded worktree path"
    );
    verified_dir(&record.worktree.path).await?;
    git::check_checkout(&record.worktree.path, &[]).await?;
    ensure!(
        common_dir(&record.worktree.path).await? == common_dir(&record.repo).await?,
        "The recorded worktree no longer belongs to the original repository"
    );
    Ok(())
}

async fn verify_setup_checkout(parent: &Path, record: &Record) -> Result<()> {
    verified_dir(&record.repo).await?;
    git::check_checkout(&record.repo, &[]).await?;
    verify_recorded_checkout(parent, record).await?;
    let branch = git::git_text(&record.worktree.path, &["branch", "--show-current"]).await?;
    if record.source.is_change_request() {
        let path = &record.worktree.path;
        ensure!(
            branch.trim().is_empty() && resolve(path, "HEAD").await? == record.worktree.base_ref,
            "The reviewed change request checkout has moved"
        );
        ensure!(
            git::git_text(
                path,
                &[
                    "status",
                    "--porcelain=v1",
                    "--untracked-files=all",
                    "--ignored=matching",
                    "--ignore-submodules=none"
                ]
            )
            .await?
            .is_empty(),
            "The reviewed change request checkout has local changes"
        );
        return Ok(());
    }
    ensure!(
        branch.trim_end_matches(['\r', '\n']) == record.worktree.branch,
        "The recorded worktree is no longer on its original branch"
    );
    resolve(&record.worktree.path, "HEAD").await?;
    Ok(())
}

async fn existing(parent: &Path, file: &Path, mut record: Record) -> Result<PreparedWorktree> {
    ensure_checkout_ready(&record)?;
    verify_recorded_checkout(parent, &record).await?;
    if record.worktree.setup == SetupState::Running && !setup_active(file) {
        // The completing operation could have updated the record while we verified the checkout.
        if let Some(latest) = load(file).await? {
            record = latest;
        }
        if record.worktree.setup == SetupState::Running {
            record.worktree.setup = SetupState::Failed {
                error: SETUP_INTERRUPTED.into(),
            };
        }
    }
    Ok(record.worktree)
}

async fn common_dir(root: &Path) -> Result<String> {
    Ok(git::git_text(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?
    .trim_end()
    .to_owned())
}

fn validate_source(source: &WorktreeSource) -> Result<()> {
    if source.is_change_request() {
        ensure!(
            source.action == Some(WorktreeAction::Checkout)
                || (source.github_pr_number.is_some() && source.action.is_none()),
            "A change request requires checkout"
        );
        ensure!(
            source.ref_name.is_none()
                && source.base_branch.is_none()
                && source.branch_name.is_none(),
            "A change request cannot be combined with a Git branch or reference"
        );
    }
    for value in [&source.ref_name, &source.branch_name, &source.base_branch]
        .into_iter()
        .flatten()
    {
        ensure!(
            !value.trim().is_empty()
                && value.len() <= 512
                && !value.starts_with('-')
                && !value.chars().any(char::is_control),
            "Invalid Git reference or branch name"
        );
    }
    if let Some(slug) = &source.worktree_slug {
        ensure!(
            valid_slug(slug),
            "Invalid worktree slug; use a single name with letters, numbers, hyphens, or underscores"
        );
    }
    Ok(())
}

fn valid_slug(slug: &str) -> bool {
    let lower = slug.to_ascii_lowercase();
    !slug.is_empty()
        && slug.len() <= 100
        && slug
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        && slug.bytes().any(|c| c.is_ascii_alphanumeric())
        && !matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        && !((lower.starts_with("com") || lower.starts_with("lpt"))
            && lower.len() == 4
            && lower.as_bytes()[3].is_ascii_digit())
}

fn derived_slug(name: &str) -> String {
    let result: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(90)
        .collect();
    let result = result.trim_matches('-');
    if valid_slug(result) {
        result.into()
    } else {
        "worktree".into()
    }
}

async fn plan_change_request(
    repo: &Path,
    parent: &Path,
    source: &WorktreeSource,
    request: ChangeRequest<'_>,
) -> Result<(PreparedWorktree, String, bool)> {
    let rows = git::list(repo).await?;
    let rows = rows["worktrees"]
        .as_array()
        .context("Invalid Git worktree list")?;
    let slug = match &source.worktree_slug {
        Some(slug) => slug.clone(),
        None => format!("change-{}", request.number),
    };
    let path = free_path(parent, &slug, rows).await?;
    let commit = request
        .fetch(repo, source.approved_https_origin.as_deref())
        .await?;
    Ok((
        PreparedWorktree {
            path,
            branch: "HEAD".into(),
            base_ref: commit.clone(),
            setup: SetupState::Blocked {
                reason: format!(
                    "Scripts are blocked for {} #{} at {}. Review the checkout before running setup.",
                    request.label(),
                    request.number,
                    commit
                ),
            },
            setup_commands: Vec::new(),
        },
        commit,
        false,
    ))
}

async fn plan(
    repo: &Path,
    parent: &Path,
    source: &WorktreeSource,
) -> Result<(PreparedWorktree, String, bool)> {
    let rows = git::list(repo).await?;
    let rows = rows["worktrees"]
        .as_array()
        .context("Invalid Git worktree list")?;
    let names = git::git_text(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .await?;
    let exists = |name: &str| {
        names
            .lines()
            .any(|line| line.strip_prefix("refs/heads/") == Some(name))
    };
    let occupied = |name: &str| {
        rows.iter().any(|row| {
            row["branch"]
                .as_str()
                .and_then(|branch| branch.strip_prefix("refs/heads/"))
                == Some(name)
        })
    };
    let checkout = source.action == Some(WorktreeAction::Checkout);
    let (branch, base_ref, target, create_branch) = if checkout {
        let reference = source
            .ref_name
            .as_deref()
            .context("Checkout requires a local branch or a cached remote branch")?
            .trim();
        let local = reference.strip_prefix("refs/heads/").unwrap_or(reference);
        git::check_branch(repo, local).await?;
        if exists(local) {
            let origin = format!("refs/remotes/origin/{local}");
            // A short checkout name can use the matching origin as its default
            // comparison. An exact local ref always keeps its local comparison.
            let base = if reference == local
                && matches!(local, "main" | "master")
                && names.lines().any(|name| name == origin)
            {
                origin
            } else {
                local.to_owned()
            };
            if occupied(local) {
                (
                    local.to_owned(),
                    base,
                    resolve(repo, &format!("refs/heads/{local}")).await?,
                    true,
                )
            } else {
                (local.to_owned(), base, local.to_owned(), false)
            }
        } else {
            let remote = reference.strip_prefix("refs/remotes/").unwrap_or(reference);
            ensure!(
                names
                    .lines()
                    .any(|line| line.strip_prefix("refs/remotes/") == Some(remote)),
                "Checkout branch is not available locally"
            );
            let (_, local) = remote.split_once('/').context("Invalid remote branch")?;
            ensure!(local != "HEAD", "Select an explicit remote branch");
            (
                local.to_owned(),
                remote.to_owned(),
                resolve(repo, &format!("refs/remotes/{remote}")).await?,
                true,
            )
        }
    } else {
        let branch = source
            .branch_name
            .as_deref()
            .or(source.worktree_slug.as_deref())
            .unwrap_or("worktree");
        let base_ref = match source.ref_name.as_deref().or(source.base_branch.as_deref()) {
            Some(explicit) => {
                let remote = format!("refs/remotes/origin/{explicit}");
                if !explicit.starts_with("refs/") && names.lines().any(|name| name == remote) {
                    remote
                } else {
                    explicit.to_owned()
                }
            }
            None => default_base(repo).await?,
        };
        (
            branch.to_owned(),
            base_ref.clone(),
            resolve(repo, &base_ref).await?,
            true,
        )
    };
    let slug = source
        .worktree_slug
        .clone()
        .unwrap_or_else(|| derived_slug(&branch));
    let path = free_path(parent, &slug, rows).await?;
    let branch = if create_branch {
        (0..1000)
            .map(|i| suffix(&branch, i))
            .find(|candidate| !exists(candidate) && !occupied(candidate))
            .context("No available branch name")?
    } else {
        branch
    };
    git::check_branch(repo, &branch).await?;
    Ok((
        PreparedWorktree {
            path,
            branch,
            base_ref,
            setup: SetupState::Running,
            setup_commands: Vec::new(),
        },
        target,
        create_branch,
    ))
}

async fn default_base(repo: &Path) -> Result<String> {
    for reference in [
        "refs/remotes/origin/HEAD",
        "refs/heads/main",
        "refs/heads/master",
        "HEAD",
    ] {
        if resolve(repo, reference).await.is_ok() {
            return Ok(reference.into());
        }
    }
    bail!("Cannot create a worktree before the repository has a commit")
}

async fn resolve(repo: &Path, reference: &str) -> Result<String> {
    let spec = format!("{reference}^{{commit}}");
    let output = git::git_text(repo, &["rev-parse", "--verify", "--end-of-options", &spec])
        .await
        .with_context(|| format!("Git start reference {reference:?} was not found locally"))?;
    let sha = output.trim();
    ensure!(
        matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid Git start commit"
    );
    Ok(sha.into())
}

fn suffix(name: &str, i: usize) -> String {
    if i == 0 {
        name.to_owned()
    } else {
        format!("{name}-{i}")
    }
}

async fn free_path(parent: &Path, slug: &str, rows: &[Value]) -> Result<PathBuf> {
    ensure!(
        !slug.starts_with("retained-wks_"),
        "worktree name is reserved for recovery"
    );
    for i in 0..1000 {
        let path = parent.join(suffix(slug, i));
        match fs::symlink_metadata(retirement_receipt(&path)?).await {
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        if rows.iter().any(|row| {
            row["worktree"]
                .as_str()
                .is_some_and(|cwd| Path::new(cwd) == path)
        }) {
            continue;
        }
        match fs::symlink_metadata(&path).await {
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(path),
            Err(error) => return Err(error.into()),
        }
    }
    bail!("No available worktree destination")
}

/// Reserve a moved checkout's original slug outside the checkout itself.
pub fn retirement_receipt(source: &Path) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let name = source.file_name().context("invalid retirement source")?;
    let hash: String = Sha256::digest(name.as_encoded_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(source
        .parent()
        .context("invalid retirement parent")?
        .join(".pilsner-creation")
        .join(format!("retirement-{hash}.json")))
}

async fn verified_dir(path: &Path) -> Result<PathBuf> {
    let canonical = fs::canonicalize(path)
        .await
        .context("Resolve worktree directory")?;
    ensure!(
        path == canonical && fs::symlink_metadata(path).await?.is_dir(),
        "Worktree directories must be real, canonical directories"
    );
    Ok(canonical)
}

async fn record_path(parent: &Path, id: &str, create: bool) -> Result<PathBuf> {
    ensure!(
        id.strip_prefix("wks_")
            .is_some_and(|suffix| suffix.len() == 16
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
        "Invalid workspace creation ID"
    );
    let dir = parent.join(".pilsner-creation");
    if create {
        match fs::create_dir(&dir).await {
            Ok(()) => {
                #[cfg(unix)]
                fs::File::open(parent).await?.sync_all().await?;
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.into()),
        }
    }
    match fs::symlink_metadata(&dir).await {
        Ok(metadata) => ensure!(metadata.is_dir(), "Invalid workspace operation directory"),
        Err(error) if !create && error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    Ok(dir.join(format!("{id}.json")))
}

async fn load(path: &Path) -> Result<Option<Record>> {
    match fs::symlink_metadata(path).await {
        Ok(metadata) => ensure!(
            metadata.is_file() && metadata.len() <= MAX_RECORD,
            "Invalid workspace creation record"
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    Ok(Some(serde_json::from_slice(&fs::read(path).await?)?))
}

async fn save(path: &Path, record: &Record) -> Result<()> {
    let bytes = serde_json::to_vec(record)?;
    ensure!(
        bytes.len() as u64 <= MAX_RECORD,
        "Workspace creation record exceeds the size limit"
    );
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .await?;
    let result = async {
        file.write_all(&bytes).await?;
        file.sync_all().await?;
        drop(file);
        fs::rename(&temp, path).await?;
        #[cfg(unix)]
        fs::File::open(path.parent().context("Missing creation record directory")?)
            .await?
            .sync_all()
            .await?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_file(temp).await;
    }
    result
}

async fn run_setup(
    repo: &Path,
    path: &Path,
    trusted: bool,
    copy_includes: bool,
    mut observe: impl FnMut(&[Value]) + Send,
) -> Result<SetupState> {
    let report = config::read(path).await?;
    if !trusted {
        return Ok(
            if report
                .config()?
                .is_none_or(|config| config.setup.is_empty())
            {
                SetupState::Completed
            } else {
                SetupState::Blocked {
                    reason: TRUST_REQUIRED.into(),
                }
            },
        );
    }
    let commands = report
        .automation(AutomationTrust::Trusted)?
        .map_or(&[][..], |config| config.setup.as_slice());
    if copy_includes {
        git::copy_included(repo, path)
            .await
            .context("Copy .worktreeinclude files")?;
    }
    let env = BTreeMap::from([
        ("PASEO_ROOT_PATH", repo),
        ("PASEO_SOURCE_CHECKOUT_PATH", repo),
        ("PASEO_WORKTREE_PATH", path),
    ]);
    let mut summaries = Vec::new();
    let mut remaining = SETUP_LOG_BYTES;
    let setup = async {
        for (index, command) in commands.iter().enumerate() {
            let (program, args) = if cfg!(windows) {
                ("cmd.exe", vec!["/D", "/S", "/C", command.as_str()])
            } else {
                ("/bin/sh", vec!["-c", command.as_str()])
            };
            let visible = summaries.len() < SETUP_LOG_COMMANDS;
            let mut log = Vec::new();
            let mut sent = None;
            let started = std::time::Instant::now();
            if visible {
                summaries.push(
                    json!({"index":index+1,"command":format!("Setup command {}",index+1),
                    "log":"","status":"running","exitCode":null}),
                );
            }
            let result = crate::scripts::run_observed(
                path,
                json!({"program":program,"args":args,"env":env,"trusted":true}),
                |chunk| {
                    if !visible || log.len() == remaining {
                        return;
                    }
                    let keep = (remaining - log.len()).min(chunk.len());
                    log.extend_from_slice(&chunk[..keep]);
                    if sent.is_none_or(|at: std::time::Instant| at.elapsed().as_millis() >= 100) {
                        summaries[index]["log"] = json!(String::from_utf8_lossy(&log));
                        observe(&summaries);
                        sent = Some(std::time::Instant::now());
                    }
                },
            )
            .await;
            if visible {
                remaining -= log.len();
                let summary = &mut summaries[index];
                summary["log"] = json!(String::from_utf8_lossy(&log));
                let code = result.as_ref().ok().and_then(|v| v["exit_code"].as_i64());
                summary["exitCode"] = json!(code);
                summary["status"] = json!(if code == Some(0) {
                    "completed"
                } else {
                    "failed"
                });
                summary["durationMs"] = json!(started.elapsed().as_millis() as u64);
                observe(&summaries);
            }
            let result = result.with_context(|| {
                format!("Worktree setup command {} could not finish", index + 1)
            })?;
            ensure!(
                result["success"] == true,
                "Worktree setup command {} failed (exit {})",
                index + 1,
                result["exit_code"]
            );
        }
        Ok::<_, anyhow::Error>(SetupState::Completed)
    };
    setup.await
}
