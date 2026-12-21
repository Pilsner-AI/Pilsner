//! Script tunnel authorization, worker binding, and request replay.
mod discovery;
use super::{listener, *};
use crate::access::AccessPolicy;
pub(crate) use discovery::LIST as TUNNEL_PROVIDERS;
use pilsner_terminal::{TerminalClient, TerminalInfo};
use pilsner_tunnels::{ScriptExposure, ScriptTarget, TunnelStatus};
use pilsner_workspaces::config::{self, AutomationTrust, ScriptConfig, ScriptKind};
use std::{
    collections::{HashSet, VecDeque},
    path::Path,
};

pub(crate) const TUNNEL_OPEN: &str = "workspace.script.tunnel.open.request";
pub(crate) const TUNNEL_CLOSE: &str = "workspace.script.tunnel.close.request";

pub(crate) fn tunnel_reply(request: &Value, outcome: Result<Value>) -> Value {
    let kind = if request["type"] == TUNNEL_OPEN {
        "workspace.script.tunnel.open.response"
    } else {
        "workspace.script.tunnel.close.response"
    };
    let mut payload = outcome.unwrap_or_else(|_| {
        json!({
            "workspaceId":request["workspaceId"].as_str().unwrap_or_default(),
            "scriptName":request["scriptName"].as_str().unwrap_or_default(),
            "script":null,"error":"Could not change the service tunnel. Check the running script, approved profile and access."
        })
    });
    payload["requestId"] = request["requestId"].clone();
    crate::wire::session_frame(kind, payload)
}

fn current_lease(lease: Option<&crate::password::Lease>) -> Result<()> {
    ensure!(
        lease.is_none_or(|lease| matches!(lease.has_changed(), Ok(false))),
        "access changed"
    );
    Ok(())
}

pub(super) fn target(workspace: &str, run: &ScriptInfo) -> Option<ScriptTarget> {
    Some(ScriptTarget {
        workspace: workspace.into(),
        name: run.name.clone(),
        terminal: run.terminal_id.clone(),
        port: run.port?,
    })
}

pub(super) fn tunnel_row(exposure: ScriptExposure) -> Value {
    let mut row = json!({"exposureId":exposure.id,"providerId":exposure.profile,
        "url":null,"stability":null,"detail":null,"error":null});
    row["state"] = json!(match exposure.status {
        TunnelStatus::Connecting => "connecting",
        TunnelStatus::Ready { url, stability } => {
            row["url"] = json!(url);
            row["stability"] = json!(stability);
            "ready"
        }
        TunnelStatus::Closed => "closed",
        TunnelStatus::Error { message } => {
            row["error"] = json!(message);
            "error"
        }
    });
    row
}

async fn service_definition(w: &Workspace, name: &str) -> Result<ScriptConfig> {
    let cwd = Path::new(&w.cwd);
    ensure!(
        tokio::fs::canonicalize(cwd).await? == cwd,
        "workspace root changed"
    );
    let report = config::read(cwd).await?;
    let entry = report
        .automation(AutomationTrust::Trusted)?
        .and_then(|spec| spec.scripts.get(name))
        .context("unknown workspace script")?;
    ensure!(
        entry.kind == ScriptKind::Service,
        "only running workspace services can be exposed"
    );
    Ok(entry.clone())
}

async fn owns_listener(target: &ScriptTarget, terminal: &TerminalInfo) -> bool {
    if terminal.id != target.terminal
        || terminal.workspace.as_deref() != Some(target.workspace.as_str())
        || terminal.name.as_deref() != Some(target.name.as_str())
        || terminal.exit_code.is_some()
    {
        return false;
    }
    let Some(pid) = terminal.pid else {
        return false;
    };
    let port = target.port;
    let root = terminal.cwd.clone();
    tokio::task::spawn_blocking(move || listener::owns_port(pid, port, &root))
        .await
        .unwrap_or(false)
}

async fn verified_service(
    terminal: &TerminalClient,
    w: &Workspace,
    name: &str,
    entry: &ScriptConfig,
) -> Result<ScriptTarget> {
    let inventory = terminal.script_inventory().await?;
    let run = inventory
        .get(&w.id)
        .and_then(|runs| runs.iter().find(|run| run.name == name && run.running))
        .context("workspace service is not running")?;
    let target = target(&w.id, run).context("workspace service has no local port")?;
    ensure!(
        entry.port.is_none_or(|port| port == target.port),
        "workspace service port changed"
    );
    ensure!(
        inventory
            .values()
            .flatten()
            .filter(|run| run.running && run.port == Some(target.port))
            .count()
            == 1,
        "workspace service port is shared"
    );
    let record = terminal
        .list()
        .await?
        .into_iter()
        .find(|row| row.id == target.terminal)
        .context("workspace service terminal is missing")?;
    ensure!(
        Path::new(&w.cwd) == record.cwd && owns_listener(&target, &record).await,
        "workspace service does not own its loopback listener"
    );
    Ok(target)
}

pub(super) fn tunnel_scope(w: &Workspace, target: &ScriptTarget, profile: &str) -> Value {
    json!({"workspaceId":w.id,"cwd":w.cwd,"scriptName":target.name,
        "terminalId":target.terminal,"port":target.port,"providerId":profile,
        "profile":profile,"params":{"profile":profile}})
}

pub(super) fn workspace_access(
    principal: &Principal,
    policy: &dyn AccessPolicy,
    w: &Workspace,
) -> Result<()> {
    principal.check(policy, "connect", &Value::Null)?;
    principal.check(
        policy,
        "workspace.get",
        &json!({"id":w.id,"workspaceId":w.id,"cwd":w.cwd}),
    )
}

fn tunnel_authorized(
    principal: &Principal,
    policy: &dyn AccessPolicy,
    method: &str,
    w: &Workspace,
    target: &ScriptTarget,
    profile: &str,
) -> Result<()> {
    workspace_access(principal, policy, w)?;
    let scope = tunnel_scope(w, target, profile);
    principal.check(policy, method, &scope)?;
    principal.check(
        policy,
        if method == TUNNEL_OPEN {
            "tunnel.open"
        } else {
            "tunnel.close"
        },
        &scope,
    )?;
    if method == TUNNEL_OPEN {
        principal.check(policy, "service.start", &scope)?;
        principal.check(policy, "tunnel.status", &scope)?;
    }
    Ok(())
}

const TUNNEL_RECEIPTS: usize = 512;

#[derive(Clone, Debug, Eq, PartialEq)]
struct TunnelReceipt {
    opening: bool,
    request_id: String,
    target: ScriptTarget,
    profile: String,
    exposure: String,
}

#[derive(Default)]
pub(super) struct Receipts(VecDeque<TunnelReceipt>);

impl Receipts {
    fn find(
        &self,
        opening: bool,
        request_id: &str,
        target: &ScriptTarget,
    ) -> Option<&TunnelReceipt> {
        self.0.iter().find(|prior| {
            prior.opening == opening
                && prior.request_id == request_id
                && prior.target.workspace == target.workspace
                && prior.target.name == target.name
        })
    }

    fn remember(&mut self, receipt: TunnelReceipt) -> Result<()> {
        if let Some(prior) = self.find(receipt.opening, &receipt.request_id, &receipt.target) {
            ensure!(*prior == receipt, "workspace service tunnel changed");
        } else {
            if self.0.len() >= TUNNEL_RECEIPTS {
                self.0.pop_front();
            }
            self.0.push_back(receipt);
        }
        Ok(())
    }
}

impl Host {
    pub(crate) async fn script_tunnel_action(
        &self,
        principal: &Principal,
        method: &str,
        request: &Value,
        lease: Option<&crate::password::Lease>,
    ) -> Result<Value> {
        let id = string(request, "workspaceId")?;
        let name = string(request, "scriptName")?;
        let request_id = request["requestId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)
            .context("invalid request ID")?;
        ensure!(
            id.len() <= 256 && name.len() <= 256,
            "invalid workspace service"
        );
        ensure!(
            request
                .as_object()
                .is_some_and(|fields| fields.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "type" | "workspaceId" | "scriptName" | "requestId"
                    ) || method == TUNNEL_OPEN && key == "providerId"
                })),
            "only a workspace service and an operator profile may be selected"
        );

        let mut ports = self.script_ports.lock().await;
        current_lease(lease)?;
        ensure!(!*self.stop.borrow(), "host is stopping");
        let workspace_id = id.clone();
        let workspace = self.db.call(move |db| db.workspace(&workspace_id)).await?;
        ensure!(!workspace.archived, "workspace is archived");
        workspace_access(principal, self.policy.as_ref(), &workspace)?;
        let settings = self.config.read().await;
        ensure!(
            settings.trusted_workspaces.contains(&id),
            "workspace is not trusted"
        );
        let manager = &settings.tunnels;
        let terminal = self
            .existing_worker()
            .await?
            .context("no workspace service is running")?;
        if method == TUNNEL_OPEN {
            self.setup_runs.ensure_idle(&id).await?;
            let provider = string(request, "providerId")?;
            ensure!(provider.len() <= 256, "invalid tunnel provider");
            let entry = service_definition(&workspace, &name).await?;
            let target = verified_service(&terminal, &workspace, &name, &entry).await?;
            tunnel_authorized(
                principal,
                self.policy.as_ref(),
                method,
                &workspace,
                &target,
                &provider,
            )?;
            current_lease(lease)?;
            let pending = if let Some(prior) = ports.receipts.find(true, request_id, &target) {
                let exposure = manager
                    .script(&target)
                    .await
                    .context("workspace service tunnel changed")?;
                ensure!(
                    prior.target == target
                        && prior.profile == provider
                        && prior.profile == exposure.profile
                        && prior.exposure == exposure.id,
                    "workspace service tunnel changed"
                );
                None
            } else {
                Some(manager.open_script(&target, true, &provider).await?)
            };

            let workspace_id = id.clone();
            let current = self.db.call(move |db| db.workspace(&workspace_id)).await?;
            ensure!(
                !*self.stop.borrow() && !current.archived && current.cwd == workspace.cwd,
                "workspace changed during tunnel startup"
            );
            ensure!(
                service_definition(&current, &name).await? == entry
                    && verified_service(&terminal, &current, &name, &entry).await? == target,
                "workspace service changed during tunnel startup"
            );
            tunnel_authorized(
                principal,
                self.policy.as_ref(),
                method,
                &current,
                &target,
                &provider,
            )?;
            current_lease(lease)?;
            if let Some(pending) = pending {
                let (profile, exposure) = manager
                    .script_binding(&target)
                    .await
                    .context("workspace service tunnel changed")?;
                ensure!(profile == provider, "workspace service tunnel changed");
                ports.receipts.remember(TunnelReceipt {
                    opening: true,
                    request_id: request_id.into(),
                    target,
                    profile,
                    exposure,
                })?;
                pending.commit();
            }
        } else {
            ensure!(
                tokio::fs::canonicalize(&workspace.cwd).await? == Path::new(&workspace.cwd),
                "workspace root changed"
            );
            let run = terminal
                .list_scripts(&id)
                .await?
                .into_iter()
                .find(|run| run.name == name)
                .context("workspace service has no tunnel")?;
            let target = target(&id, &run).context("workspace service has no tunnel")?;
            let (profile, exposure) = manager
                .script_binding(&target)
                .await
                .context("workspace service has no tunnel")?;
            tunnel_authorized(
                principal,
                self.policy.as_ref(),
                method,
                &workspace,
                &target,
                &profile,
            )?;
            current_lease(lease)?;
            ports.receipts.remember(TunnelReceipt {
                opening: false,
                request_id: request_id.into(),
                target: target.clone(),
                profile: profile.clone(),
                exposure,
            })?;
            manager.close_script(&target, Some(&profile)).await;
        }
        drop(settings);
        let _ = self.events.send(json!({"scriptChanged":id}));
        self.health.wake.notify_one();
        let (_, mut row) = self
            .script_inventory_for(principal, &id, Some(&name))
            .await?;
        if method == TUNNEL_OPEN {
            ensure!(
                row["tunnel"]["state"] == "ready",
                "workspace service tunnel is no longer ready"
            );
        } else if row.is_object() {
            row["tunnel"] = Value::Null;
        }
        Ok(json!({"workspaceId":id,"scriptName":name,"script":row,"error":null}))
    }

    /// Recheck existing exposures from the shared service observer. The script
    /// lock prevents a delayed worker snapshot from canceling a new service.
    pub(crate) async fn reconcile_script_tunnels(&self) -> Option<HashSet<ScriptTarget>> {
        let _ports = self.script_ports.try_lock().ok()?;
        let settings = self.config.read().await;
        let manager = &settings.tunnels;
        let targets = manager.live_scripts().await;
        if targets.is_empty() {
            return Some(targets);
        }

        let mut valid = HashSet::new();
        if let Ok(Some(terminal)) = self.existing_worker().await
            && let Ok(inventory) = terminal.script_inventory().await
            && let Ok(records) = terminal.list().await
        {
            for target in targets {
                if !settings.trusted_workspaces.contains(&target.workspace) {
                    continue;
                }
                let id = target.workspace.clone();
                let Ok(workspace) = self.db.call(move |db| db.workspace(&id)).await else {
                    continue;
                };
                if workspace.archived
                    || !service_definition(&workspace, &target.name)
                        .await
                        .is_ok_and(|entry| entry.port.is_none_or(|port| port == target.port))
                {
                    continue;
                }
                let matching = inventory.get(&target.workspace).is_some_and(|runs| {
                    runs.iter().any(|run| {
                        run.running
                            && run.name == target.name
                            && run.terminal_id == target.terminal
                            && run.port == Some(target.port)
                    })
                });
                if matching
                    && let Some(record) = records.iter().find(|row| row.id == target.terminal)
                    && record.cwd == Path::new(&workspace.cwd)
                    && owns_listener(&target, record).await
                {
                    valid.insert(target);
                }
            }
        }
        manager.retain_scripts(&valid).await;
        Some(valid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_cannot_close_another_exposure() -> Result<()> {
        let mut ports = Receipts::default();
        let receipt = TunnelReceipt {
            opening: false,
            request_id: "close".into(),
            target: ScriptTarget {
                workspace: "workspace".into(),
                name: "web".into(),
                terminal: "terminal".into(),
                port: 3000,
            },
            profile: "profile".into(),
            exposure: "exposure".into(),
        };
        ports.remember(receipt.clone())?;
        ports.remember(receipt.clone())?;
        let mut replacement = receipt.clone();
        replacement.target.terminal = "terminal-next".into();
        assert!(ports.remember(replacement).is_err());
        let mut replacement = receipt.clone();
        replacement.profile = "profile-next".into();
        assert!(ports.remember(replacement).is_err());
        let mut replacement = receipt;
        replacement.exposure = "exposure-next".into();
        assert!(ports.remember(replacement.clone()).is_err());
        replacement.request_id = "another-close".into();
        ports.remember(replacement)?;
        Ok(())
    }
}
