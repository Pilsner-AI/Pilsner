//! The checkout journal owns the one-shot decision. SQLite projects it into directory pages.
use super::{Host, Store, access::Principal, wire::managed};
use anyhow::{Result, ensure};
use pilsner_storage::Workspace;
use pilsner_workspaces::creation::{
    SetupState, reserve_blocked_setup, reserve_reviewed_setup, worktree_setup,
};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};
use tokio::{sync::Mutex, task::JoinHandle};

#[derive(Default)]
pub(super) struct Runs(Mutex<HashMap<String, JoinHandle<()>>>);

impl Runs {
    pub(super) async fn ensure_idle(&self, id: &str) -> Result<()> {
        ensure!(
            self.0
                .lock()
                .await
                .get(id)
                .is_none_or(JoinHandle::is_finished),
            "wait for workspace setup to finish"
        );
        Ok(())
    }

    pub(super) async fn shutdown(&self) {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        for (_, mut task) in self.0.lock().await.drain() {
            if tokio::time::timeout_at(end, &mut task).await.is_err() {
                task.abort();
                let _ = task.await;
            }
        }
    }
}

pub(super) fn snapshot(
    w: &Workspace,
    branch: &str,
    setup: &SetupState,
    commands: &[Value],
) -> Value {
    let error = match setup {
        SetupState::Failed { error } if error.starts_with("paseo.json:") => {
            Some("Failed to parse paseo.json at the workspace root.")
        }
        SetupState::Failed { error } if error.starts_with("pilsner.json:") => {
            Some("Failed to parse pilsner.json at the workspace root.")
        }
        SetupState::Failed { .. } => {
            Some("Setup failed or was interrupted. Inspect the checkout before proceeding.")
        }
        SetupState::Blocked { reason } => Some(reason.as_str()),
        _ => None,
    };
    let commands: Vec<_> = commands
        .iter()
        .cloned()
        .map(|mut item| {
            item["cwd"] = json!(w.cwd);
            item
        })
        .collect();
    json!({"status":json!(setup)["status"],"detail":{"type":"worktree_setup","worktreePath":w.cwd,
        "branchName":branch,"log":"","commands":commands},"error":error})
}

pub(super) async fn recover(home: &Path, store: &mut Store) -> Result<()> {
    for w in store.pending_worktree_setups()? {
        if !managed::is_managed(home, &w) {
            continue;
        }
        let parent = home.join("worktrees").join(managed::bucket(&w.project_id));
        // Never issue a second command after losing a completion acknowledgement.
        let state = match worktree_setup(&parent, &w.id).await {
            Ok(Some(saved))
                if saved.path == Path::new(&w.cwd) && saved.setup == SetupState::Completed =>
            {
                "completed"
            }
            _ => "failed",
        };
        store.project_setup_state(&w, state)?;
    }
    Ok(())
}

impl Host {
    pub(super) async fn start_workspace_setup(
        self: &Arc<Self>,
        principal: &Principal,
        id: &str,
        local_owner: bool,
    ) -> Result<bool> {
        // Share the admission lock with archive and script start, never with the script itself.
        let _admission = self.script_ports.lock().await;
        let target = id.to_owned();
        let (w, project, fields) = self
            .db
            .call(move |db| {
                let w = db.workspace(&target)?;
                ensure!(!w.archived, "workspace archived");
                let project = db.project(&w.project_id)?;
                Ok((w, project, db.workspace_fields(&target)?))
            })
            .await?;
        let resource = json!({"workspaceId":id,"projectId":w.project_id,"cwd":w.cwd});
        principal.check(self.policy.as_ref(), "workspace.get", &resource)?;
        if w.kind != "worktree" || fields["setupStatus"] == "completed" {
            return Ok(false);
        }
        ensure!(
            managed::is_managed(&self.home, &w) && project.kind == "git",
            "not a managed Git checkout"
        );
        let mut runs = self.setup_runs.0.lock().await;
        runs.retain(|_, task| !task.is_finished());
        if runs.contains_key(id) {
            return Ok(false);
        }
        ensure!(runs.len() < 4 && !*self.stop.borrow(), "setup unavailable");
        let source = project.clone();
        let root_id = self
            .db
            .call(move |db| db.setup_source_workspace(&source))
            .await?;
        let settings = self.config.read().await;
        ensure!(
            settings.trusted_workspaces.contains(&w.id)
                && settings.trusted_workspaces.contains(&root_id),
            "source and worktree trust required"
        );
        let source = json!({"projectId":project.id,"workspaceId":root_id,"cwd":project.root,"targetWorkspaceId":id});
        let authorize = || -> Result<()> {
            principal.check(self.policy.as_ref(), "worktree.copy_include", &source)?;
            principal.check(self.policy.as_ref(), "script.run", &resource)
        };
        authorize()?;
        let parent = self
            .home
            .join("worktrees")
            .join(managed::bucket(&project.id));
        let repo = Path::new(&project.root);
        let path = Path::new(&w.cwd);
        let reservation = if fields["branch"] == "HEAD" {
            ensure!(
                local_owner
                    && !self.remote_listener
                    && self.listen.ip().is_loopback()
                    && principal.session.is_none()
                    && matches!(
                        principal.origin,
                        crate::access::Origin::Local | crate::access::Origin::ManagedLocal
                    ),
                "change request setup requires the local owner"
            );
            let head = fields["baseBranch"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("missing change request commit"))?;
            reserve_reviewed_setup(&parent, id, repo, path, head).await?
        } else {
            reserve_blocked_setup(&parent, id, repo, path).await?
        };
        let Some(reserved) = reservation else {
            return Ok(false);
        };
        let branch = fields["branch"].as_str().unwrap_or_default().to_owned();
        self.publish_setup(&w, &branch, &SetupState::Running, &[])
            .await?;
        let host = self.clone();
        if authorize().is_err() || *self.stop.borrow() {
            drop(reserved);
            self.publish_setup(
                &w,
                &branch,
                &SetupState::Failed {
                    error: "Setup authorization changed".into(),
                },
                &[],
            )
            .await?;
            anyhow::bail!("setup authorization changed");
        }
        runs.insert(id.to_owned(), tokio::spawn(async move {
            let mut revision = 0;
            let (state, commands) = match reserved.run_observed(|commands| {
                revision += 1;
                let mut current = snapshot(&w,&branch,&SetupState::Running,commands);
                current["setupRevision"] = json!(revision);
                let _ = host.events.send(json!({"setupChanged":w.id,"snapshot":current}));
            }).await {
                Ok(result) => (result.setup, result.setup_commands),
                Err(_) => (SetupState::Failed {error:"Setup did not finish".into()}, Vec::new()),
            };
            if host.publish_setup(&w,&branch,&state,&commands).await.is_err() {
                tracing::warn!("Could not publish setup outcome; reconcile from the checkout journal on restart");
            }
        }));
        Ok(true)
    }

    async fn publish_setup(
        &self,
        w: &Workspace,
        branch: &str,
        setup: &SetupState,
        commands: &[Value],
    ) -> Result<()> {
        let state = match setup {
            SetupState::Running => "running",
            SetupState::Completed => "completed",
            SetupState::Failed { .. } => "failed",
            SetupState::Blocked { .. } => anyhow::bail!("setup was not reserved"),
        };
        let workspace = w.clone();
        self.db
            .call(move |db| db.project_setup_state(&workspace, state))
            .await?;
        let _ = self.events.send(json!({"workspaceChanged":w.id}));
        let _ = self
            .events
            .send(json!({"setupChanged":w.id,"snapshot":snapshot(w,branch,setup,commands)}));
        Ok(())
    }
}
