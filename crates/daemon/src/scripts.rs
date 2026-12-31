//! Workspace-local PTY scripts. Configuration is data until the host grants trust.
mod listener;
mod tunnel;

use super::*;
use crate::{access::Principal, dispatch::string};
use pilsner_storage::Workspace;
use pilsner_terminal::{CreateTerminal, ScriptInfo};
use pilsner_workspaces::config::{self, AutomationTrust, ScriptKind, WorkspaceConfig};
use std::{
    collections::{BTreeMap, HashSet},
    net::{Ipv4Addr, TcpListener},
    path::Path,
};

pub(super) use tunnel::{TUNNEL_CLOSE, TUNNEL_OPEN, TUNNEL_PROVIDERS, tunnel_reply};
use tunnel::{target, tunnel_row, tunnel_scope, workspace_access};

#[derive(Default)]
pub(super) struct Ports {
    ports: HashMap<(String, String), u16>,
    receipts: tunnel::Receipts,
}

impl Ports {
    fn environment(
        &mut self,
        w: &Workspace,
        config: &WorkspaceConfig,
        script: &str,
        live: &[ScriptInfo],
    ) -> Result<(Option<u16>, BTreeMap<String, String>)> {
        let mut env = BTreeMap::new();
        for prefix in ["PILSNER", "PASEO"] {
            env.insert(format!("{prefix}_WORKSPACE_ID"), w.id.clone());
            env.insert(format!("{prefix}_WORKTREE_PATH"), w.cwd.clone());
        }
        if config.scripts[script].kind != ScriptKind::Service {
            return Ok((None, env));
        }
        self.ports
            .retain(|(id, name), _| id != &w.id || config.scripts.contains_key(name));
        let mut assigned = HashSet::new();
        let mut names = HashSet::new();
        let mut own = None;
        let mut candidates = vec![];
        for (name, definition) in &config.scripts {
            if definition.kind != ScriptKind::Service {
                continue;
            }
            let variable = name
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("_")
                .to_ascii_uppercase();
            ensure!(
                !variable.is_empty() && names.insert(variable.clone()),
                "ambiguous workspace service environment name"
            );
            let key = (w.id.clone(), name.clone());
            let active = live
                .iter()
                .find(|s| s.name == *name && s.running)
                .and_then(|s| s.port);
            let port = if let Some(port) = active
                .or(definition.port)
                .or_else(|| self.ports.get(&key).copied())
            {
                port
            } else {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
                let port = listener.local_addr()?.port();
                candidates.push(listener);
                port
            };
            ensure!(
                assigned.insert(port),
                "workspace services require distinct ports"
            );
            if name == script {
                own = Some(port);
                env.insert("HOST".into(), "127.0.0.1".into());
                env.insert("PORT".into(), port.to_string());
                for prefix in ["PILSNER", "PASEO"] {
                    env.insert(format!("{prefix}_PORT"), port.to_string());
                    env.insert(format!("{prefix}_URL"), format!("http://localhost:{port}"));
                }
            }
            for prefix in ["PILSNER", "PASEO"] {
                env.insert(
                    format!("{prefix}_SERVICE_{variable}_PORT"),
                    port.to_string(),
                );
                env.insert(
                    format!("{prefix}_SERVICE_{variable}_URL"),
                    format!("http://localhost:{port}"),
                );
            }
            ensure!(
                self.ports.len() < 4096 || self.ports.contains_key(&key),
                "workspace service port limit reached"
            );
            self.ports.insert(key, port);
        }
        Ok((own, env))
    }

    pub(super) fn clear(&mut self, id: &str) {
        self.ports.retain(|(ws, _), _| ws != id);
    }
}

impl Host {
    pub(super) async fn script_action(
        &self,
        principal: &Principal,
        method: &str,
        m: &Value,
        operation_key: Option<&str>,
    ) -> Result<Value> {
        let id = string(m, "workspaceId")?;
        let mut result = json!({"workspaceId":id,"requestId":m["requestId"],"error":null});
        let inventory = if method != "workspace.script.list.request" {
            let name = string(m, "scriptName")?;
            let mut ports = self.script_ports.lock().await;
            if method != "workspace.script.stop.request" {
                self.setup_runs.ensure_idle(&id).await?;
            }
            let key = id.clone();
            let w = self.db.call(move |db| db.workspace(&key)).await?;
            ensure!(!w.archived, "workspace is archived");
            let ctx = json!({"workspaceId":id,"scriptName":name,"cwd":w.cwd});
            let monitor_supported;
            let mut started = None;
            if method == "workspace.script.stop.request" {
                principal.check(self.policy.as_ref(), "terminal.close", &ctx)?;
                let terminal = self.terminal().await?;
                monitor_supported = terminal.supports_script_inventory();
                if let Some(run) = terminal
                    .list_scripts(&id)
                    .await?
                    .into_iter()
                    .find(|run| run.name == name)
                    && let Some(target) = target(&id, &run)
                {
                    self.config
                        .read()
                        .await
                        .tunnels
                        .close_script(&target, None)
                        .await;
                }
                terminal.stop_script(&id, &name).await?;
            } else {
                if crate::wire::managed::is_managed(&self.home, &w) {
                    let parent = self
                        .home
                        .join("worktrees")
                        .join(crate::wire::managed::bucket(&w.project_id));
                    let checkout = pilsner_workspaces::creation::worktree_setup(&parent, &id)
                        .await?
                        .context("worktree setup record missing")?;
                    if checkout.branch == "HEAD" {
                        use pilsner_workspaces::creation::SetupState;
                        match checkout.setup {
                            SetupState::Completed => (),
                            SetupState::Blocked { reason } => anyhow::bail!("{reason}"),
                            _ => anyhow::bail!(
                                "Review and complete change request setup before running scripts"
                            ),
                        }
                    }
                }
                let settings = self.config.read().await;
                ensure!(
                    settings.trusted_workspaces.contains(&w.id),
                    "workspace automation requires a trusted source"
                );
                let cwd = PathBuf::from(&w.cwd);
                ensure!(
                    tokio::fs::canonicalize(&cwd).await? == cwd,
                    "workspace root changed"
                );
                let report = config::read(&cwd).await?;
                let spec = report
                    .automation(AutomationTrust::Trusted)?
                    .context("workspace configuration missing")?;
                let entry = spec
                    .scripts
                    .get(&name)
                    .context("unknown workspace script")?;
                let operation = if entry.kind == ScriptKind::Service {
                    "service.start"
                } else {
                    "script.run"
                };
                principal.check(self.policy.as_ref(), operation, &ctx)?;
                principal.check(self.policy.as_ref(), "terminal.create", &ctx)?;
                let terminal = self.terminal().await?;
                monitor_supported = terminal.supports_script_inventory();
                let live = terminal.list_scripts(&id).await?;
                let key = operation_key.filter(|_| terminal.supports_script_wait());
                ensure!(
                    key.is_some() || !live.iter().any(|r| r.name == name && r.running),
                    "script is already running"
                );
                let (port, env) = ports.environment(&w, spec, &name, &live)?;
                let (shell, flag) = if cfg!(windows) {
                    ("cmd.exe", "/C")
                } else {
                    ("/bin/sh", "-c")
                };
                let info = terminal
                    .start_script_keyed(
                        &id,
                        &name,
                        port,
                        CreateTerminal {
                            default_colors: None,
                            cwd,
                            program: shell.into(),
                            args: vec![flag.into(), entry.command.clone()],
                            env,
                            rows: 24,
                            cols: 100,
                        },
                        key,
                    )
                    .await?;
                result["terminalId"] = json!(info.terminal_id);
                started = Some(info);
            }
            result["scriptName"] = json!(name);
            if monitor_supported {
                self.health.wake.notify_one();
            } else {
                let _ = self.events.send(json!({"scriptChanged":id}));
            }
            // Capture the exact outcome before another launch can replace the
            // terminal registered for this name.
            let (inventory, mut outcome) = self
                .script_inventory_for(principal, &id, Some(&name))
                .await?;
            if let Some(info) = started
                && outcome["terminalId"] != info.terminal_id
            {
                // An idempotent replay can refer to a terminal that was already replaced.
                outcome = json!({"scriptName":name,"terminalId":info.terminal_id,
                    "type":if info.port.is_some() {"service"} else {"script"},
                    "lifecycle":"stopped","health":null,"port":null,"exitCode":null});
            }
            result["script"] = outcome;
            inventory
        } else {
            self.script_inventory(principal, id).await?
        };
        result["scripts"] = inventory["scripts"].clone();
        result["error"] = inventory["config"]["error"].clone();
        Ok(result)
    }

    pub(super) async fn script_runs(&self, workspace: &str) -> Result<Vec<ScriptInfo>> {
        if !self.home.join("runtime/worker.json").try_exists()? {
            return Ok(vec![]);
        }
        Ok(self.terminal().await?.list_scripts(workspace).await?)
    }

    pub(super) async fn script_inventory(
        &self,
        principal: &Principal,
        id: String,
    ) -> Result<Value> {
        Ok(self.script_inventory_for(principal, &id, None).await?.0)
    }

    async fn script_inventory_for(
        &self,
        principal: &Principal,
        id: &str,
        requested: Option<&str>,
    ) -> Result<(Value, Value)> {
        let id = id.to_owned();
        let w = self.db.call(move |db| db.workspace(&id)).await?;
        ensure!(!w.archived, "workspace is archived");
        let mut result =
            pilsner_workspaces::execute(Path::new(&w.cwd), "script.list", Value::Null).await?;
        let live = self.script_runs(&w.id).await?;
        let rows = result["scripts"]
            .as_array_mut()
            .context("script inventory unavailable")?;
        let mut outcome = Value::Null;
        let settings = self.config.read().await;
        let show_tunnels = settings.trusted_workspaces.contains(&w.id)
            && workspace_access(principal, self.policy.as_ref(), &w).is_ok();
        for run in live {
            let mut removed;
            let row = if let Some(row) = rows.iter_mut().find(|row| row["scriptName"] == run.name) {
                row
            } else {
                // A removed script disappears from listings on exit, but its
                // stop reply still describes the worker's final record.
                if !run.running && requested != Some(&run.name) {
                    continue;
                }
                removed = json!({"scriptName":run.name,"type":if run.port.is_some(){"service"}else{"script"},"hostname":"127.0.0.1","health":null,"port":null});
                if run.running {
                    rows.push(removed);
                    rows.last_mut().unwrap()
                } else {
                    &mut removed
                }
            };
            row["lifecycle"] = json!(if run.running { "running" } else { "stopped" });
            row["terminalId"] = json!(run.terminal_id);
            row["exitCode"] = json!(run.exit_code);
            row["health"] = json!(self.health.health(&w.id, &run).await);
            if run.running {
                row["port"] = json!(run.port);
                if show_tunnels
                    && let Some(target) = target(&w.id, &run)
                    && let Some(exposure) = settings.tunnels.script(&target).await
                    && principal
                        .check(
                            self.policy.as_ref(),
                            "tunnel.status",
                            &tunnel_scope(&w, &target, &exposure.profile),
                        )
                        .is_ok()
                {
                    row["tunnel"] = tunnel_row(exposure);
                }
            }
            if requested == Some(&run.name) {
                outcome = row.clone();
            }
        }
        Ok((result, outcome))
    }
}
