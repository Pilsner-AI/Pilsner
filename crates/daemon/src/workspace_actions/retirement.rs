//! Move a host-managed checkout intact after its workspace is archived.
use super::*;
use std::{io::ErrorKind, path::PathBuf};

pub(super) struct Checkout {
    home: PathBuf,
    root: PathBuf,
    source: PathBuf,
    destination: PathBuf,
}

pub(super) fn destination(workspace: &Workspace) -> Result<PathBuf> {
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

impl Checkout {
    pub(super) async fn prepare(host: &Host, workspace: &Workspace) -> Result<Self> {
        let id = workspace.project_id.clone();
        let project = host.db.call(move |db| db.project(&id)).await?;
        let root = PathBuf::from(project.root);
        ensure!(
            project.kind == "git"
                && root.is_absolute()
                && !root.starts_with(&host.home)
                && !host.home.starts_with(&root)
                && tokio::fs::canonicalize(&root).await? == root,
            "invalid registered Git repository"
        );
        let source = PathBuf::from(&workspace.cwd);
        let destination = destination(workspace)?;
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
        };
        this.check(workspace.archived)?;
        Ok(this)
    }

    fn check(&self, archived: bool) -> Result<bool> {
        match self.source.symlink_metadata() {
            Ok(_) => {
                crate::recovery::verify_managed_checkout(&self.home, &self.source, &self.root)?;
                match self.destination.symlink_metadata() {
                    Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
                    _ => anyhow::bail!("checkout recovery path is already occupied"),
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound && archived => {
                crate::recovery::verify_managed_checkout(
                    &self.home,
                    &self.destination,
                    &self.root,
                )?;
                Ok(true)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn relocate(self) -> Result<PathBuf> {
        if !self.check(true)? {
            pilsner_workspaces::move_worktree(&self.root, &self.source, &self.destination).await?;
            ensure!(
                self.check(true)?,
                "checkout did not reach its recovery path"
            );
        }
        Ok(self.destination)
    }
}
