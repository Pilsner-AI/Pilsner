//! Resolve a client checkout against current local registrations.
use crate::{Host, wire};
use anyhow::{Context, Result, ensure};
use std::path::PathBuf;

#[derive(PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) id: String,
    pub(crate) base: Option<String>,
    pub(crate) root: PathBuf,
    pub(crate) blocked: Vec<PathBuf>,
}

impl Scope {
    pub(crate) async fn resolve(
        host: &Host,
        cwd: String,
        workspace: Option<String>,
    ) -> Result<Self> {
        let home = host.home.clone();
        host.db
            .call(move |db| {
                let selected = match workspace {
                    Some(id) => db.workspace(&id)?,
                    None => db
                        .index_scopes(Some(&cwd), 1)?
                        .pop()
                        .context("No active checkout")?,
                };
                ensure!(
                    !selected.archived && selected.cwd == cwd,
                    "Workspace changed"
                );
                let root = PathBuf::from(&cwd);
                let mut blocked = db.nested_checkout_roots(&root)?;
                if !wire::managed::is_managed(&home, &selected) {
                    ensure!(!root.starts_with(&home), "Private daemon path");
                    blocked.push(home);
                }
                let base = if selected.kind == "worktree" {
                    db.worktree_descriptors()?
                        .get(&selected.id)
                        .and_then(|fields| fields["baseBranch"].as_str())
                        .map(str::to_owned)
                } else {
                    None
                };
                Ok(Self {
                    base,
                    id: selected.id,
                    root,
                    blocked,
                })
            })
            .await
    }
}
