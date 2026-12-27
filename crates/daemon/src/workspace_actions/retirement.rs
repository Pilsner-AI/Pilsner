//! Move a host-managed checkout intact after its workspace is archived.
use super::*;
use std::{
    io::{ErrorKind, Read, Write},
    path::PathBuf,
};

pub(super) struct Checkout {
    home: PathBuf,
    root: PathBuf,
    source: PathBuf,
    destination: PathBuf,
    receipt: PathBuf,
    admin: Option<PathBuf>,
    id: String,
}

pub(crate) fn destination(workspace: &Workspace) -> Result<PathBuf> {
    ensure!(
        workspace.id.starts_with("wks_")
            && workspace
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "invalid managed workspace identity"
    );
    let source = Path::new(&workspace.cwd);
    Ok(source
        .parent()
        .context("invalid checkout parent")?
        .join(format!("retained-{}", workspace.id)))
}

fn paths(workspace: &Workspace) -> Result<(PathBuf, PathBuf)> {
    let retained = destination(workspace)?;
    let journal = retained
        .parent()
        .context("invalid recovery path")?
        .join(".pilsner-creation");
    ensure!(
        journal.symlink_metadata()?.is_dir() && journal.canonicalize()? == journal,
        "invalid recovery journal"
    );
    Ok((
        retained,
        pilsner_workspaces::creation::retirement_receipt(Path::new(&workspace.cwd))?,
    ))
}

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn pin(path: &Path, id: &str) -> Result<Option<PathBuf>> {
    if !exists(path)? {
        return Ok(None);
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 8192,
        "invalid checkout retirement receipt"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(8193).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 8192, "invalid checkout retirement receipt");
    let (workspace, admin): (String, PathBuf) = serde_json::from_slice(&bytes)?;
    ensure!(
        workspace == id && admin.is_absolute(),
        "invalid checkout retirement identity"
    );
    Ok(Some(admin))
}

fn verify_pin(home: &Path, checkout: &Path, root: &Path, admin: &Path) -> Result<()> {
    ensure!(
        crate::recovery::verify_managed_checkout(home, checkout, root)? == admin,
        "checkout does not match its recorded retirement identity"
    );
    Ok(())
}

pub(crate) fn check_recovery(home: &Path, workspace: &Workspace, root: &Path) -> Result<bool> {
    let expected = destination(workspace)?;
    let receipt = expected
        .parent()
        .context("invalid recovery path")?
        .join(".pilsner-creation");
    if !exists(&receipt)? {
        return Ok(false);
    }
    let (retained, receipt) = paths(workspace)?;
    let Some(admin) = pin(&receipt, &workspace.id)? else {
        return Ok(false);
    };
    if exists(&retained)? {
        ensure!(
            workspace.archived,
            "a retained checkout has an active workspace registration"
        );
        verify_pin(home, &retained, root, &admin)?;
    } else if exists(Path::new(&workspace.cwd))? {
        verify_pin(home, Path::new(&workspace.cwd), root, &admin)?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

pub(crate) fn is_retained_path(home: &Path, path: &Path) -> bool {
    path.strip_prefix(home.join("worktrees"))
        .is_ok_and(|relative| {
            relative.components().nth(1).is_some_and(|part| {
                part.as_os_str()
                    .as_encoded_bytes()
                    .starts_with(b"retained-wks_")
            })
        })
}

pub(crate) async fn restore(
    host: &Host,
    principal: &Principal,
    workspace: &Workspace,
) -> Result<bool> {
    if !wire::managed::is_managed(&host.home, workspace) {
        return Ok(false);
    }
    let (retained, receipt) = paths(workspace)?;
    let Some(admin) = pin(&receipt, &workspace.id)? else {
        ensure!(
            !exists(&retained)?,
            "retained checkout has no recorded retirement identity"
        );
        return Ok(false);
    };
    // The normal restore path holds the workspace script/lifecycle gate.
    let checkout = Checkout::recorded(host, workspace).await?;
    if exists(&retained)? {
        ensure!(
            principal.origin == Origin::Local
                && principal.session.is_none()
                && !host.remote_listener,
            "restoring a retired checkout requires a local owner"
        );
        ensure!(
            !exists(&checkout.source)?,
            "original checkout path is occupied; all files were left in place"
        );
        verify_pin(&host.home, &retained, &checkout.root, &admin)?;
        pilsner_workspaces::move_worktree(&checkout.root, &retained, &checkout.source).await?;
        ensure!(!exists(&retained)?, "checkout restore did not complete");
    }
    verify_pin(&host.home, &checkout.source, &checkout.root, &admin)?;
    Ok(true)
}

impl Checkout {
    pub(super) async fn prepare(host: &Host, workspace: &Workspace) -> Result<Self> {
        let this = Self::recorded(host, workspace).await?;
        this.check(workspace.archived)?;
        Ok(this)
    }

    async fn recorded(host: &Host, workspace: &Workspace) -> Result<Self> {
        let id = workspace.project_id.clone();
        let project = host.db.call(move |db| db.project(&id)).await?;
        let root = PathBuf::from(project.root);
        let current_root = tokio::fs::canonicalize(&root).await.context(
            "The source repository needed to unarchive this workspace no longer exists.",
        )?;
        ensure!(
            project.kind == "git"
                && root.is_absolute()
                && !root.starts_with(&host.home)
                && !host.home.starts_with(&root)
                && current_root == root,
            "invalid registered Git repository"
        );
        let source = PathBuf::from(&workspace.cwd);
        let (destination, receipt) = paths(workspace)?;
        let admin = pin(&receipt, &workspace.id)?;
        let parent = source.parent().context("invalid checkout parent")?;
        ensure!(
            tokio::fs::canonicalize(parent).await? == parent,
            "managed checkout parent is redirected"
        );
        let journal = pilsner_workspaces::creation::recorded_worktree_path(parent, &workspace.id)
            .await?
            .context("managed checkout journal is missing")?;
        ensure!(journal == source, "managed checkout identity changed");
        let this = Self {
            home: host.home.clone(),
            root,
            source,
            destination,
            receipt,
            admin,
            id: workspace.id.clone(),
        };
        Ok(this)
    }

    fn check(&self, archived: bool) -> Result<bool> {
        match self.source.symlink_metadata() {
            Ok(_) => {
                let admin =
                    crate::recovery::verify_managed_checkout(&self.home, &self.source, &self.root)?;
                ensure!(
                    self.admin.as_ref().is_none_or(|pin| *pin == admin),
                    "checkout identity changed"
                );
                match self.destination.symlink_metadata() {
                    Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
                    _ => anyhow::bail!("checkout recovery path is already occupied"),
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound && archived => {
                verify_pin(
                    &self.home,
                    &self.destination,
                    &self.root,
                    self.admin
                        .as_deref()
                        .context("retained checkout has no recorded retirement identity")?,
                )?;
                Ok(true)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn relocate(mut self) -> Result<PathBuf> {
        if !self.check(true)? {
            if self.admin.is_none() {
                let admin =
                    crate::recovery::verify_managed_checkout(&self.home, &self.source, &self.root)?;
                let parent = self
                    .receipt
                    .parent()
                    .context("invalid retirement receipt")?;
                let temp = parent.join(format!(".retirement-{}.tmp", uuid::Uuid::new_v4()));
                let mut options = fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options.open(&temp)?;
                let published = (|| -> Result<()> {
                    file.write_all(&serde_json::to_vec(&(&self.id, &admin))?)?;
                    file.sync_all()?;
                    fs::hard_link(&temp, &self.receipt)?;
                    Ok(())
                })();
                let _ = fs::remove_file(&temp);
                published?;
                #[cfg(unix)]
                fs::File::open(parent)?.sync_all()?;
                self.admin = Some(admin);
                self.check(true)?;
            }
            pilsner_workspaces::move_worktree(&self.root, &self.source, &self.destination).await?;
            ensure!(
                self.check(true)?,
                "checkout did not reach its recovery path"
            );
        }
        Ok(self.destination)
    }
}
