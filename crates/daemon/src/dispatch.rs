use super::*;
use pilsner_storage::{
    Agent, CreationIdentity, Workspace, valid_selected_agent_id, valid_selected_workspace_id,
};
use pilsner_terminal::{CreateTerminal, TerminalClient};
use std::path::Path;

pub(super) type ProviderRefresh = (pilsner_catalog::DiscoveryContext, Option<Vec<String>>);

fn explicit_refresh(context: &mut pilsner_catalog::DiscoveryContext, providers: Option<&[String]>) {
    context.max_age = Duration::ZERO;
    // OpenCode runs a verbose inventory and a plain compatibility fallback
    // under one deadline. A cold start can use most of the default budget.
    match providers {
        Some([provider]) if provider == "opencode" => context.timeout = Duration::from_secs(15),
        // Codex may need to exhaust the native catalog refresh before it can
        // report its built-in model inventory from an offline checkout.
        Some([provider]) if provider == "codex" => context.timeout = Duration::from_secs(25),
        _ => {}
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Discovery {
    Cached,
    WarmConfigured,
    Refresh,
}

pub(crate) fn string(v: &Value, key: &str) -> Result<String> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .with_context(|| format!("missing {key}"))
}
fn requested_creation_id(
    args: &Value,
    field: &str,
    valid: impl FnOnce(&str) -> bool,
) -> Result<Option<String>> {
    args.get(field)
        .map(|value| {
            let id = value.as_str().context("invalid requested creation ID")?;
            ensure!(valid(id), "invalid requested creation ID");
            Ok(id.to_owned())
        })
        .transpose()
}

fn name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_owned()
}

pub(super) fn mcp_servers(value: &Value) -> Result<Value> {
    pilsner_providers::validate_mcp_servers(value)?;
    Ok(value.clone())
}

pub(super) fn system_prompt(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| s.len() <= 32 * 1024 && !s.contains('\0'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("invalid system prompt")
}

fn register_project(
    db: &mut Store,
    events: &broadcast::Sender<Value>,
    cwd: &str,
    git: bool,
) -> Result<pilsner_storage::Project> {
    let (project, new) = db.register_project(cwd, &name(cwd), git)?;
    if new {
        let _ = events.send(json!({"projectChanged":project.id,"registered":true}));
    }
    Ok(project)
}

pub(super) fn discovery_context(cwd: PathBuf) -> pilsner_catalog::DiscoveryContext {
    let mut ctx =
        pilsner_catalog::DiscoveryContext::new(cwd, std::env::var_os("PATH").unwrap_or_default());
    for name in [
        "HOME",
        "USERPROFILE",
        "SYSTEMROOT",
        "LANG",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
    ] {
        if let Ok(value) = std::env::var(name) {
            ctx.env.insert(name.into(), value);
        }
    }
    ctx
}

pub(super) fn workspace_context(cwd: PathBuf) -> pilsner_catalog::DiscoveryContext {
    let mut ctx = discovery_context(cwd);
    ctx.workspace_scoped = true;
    ctx
}

impl Host {
    pub(super) async fn archive_agent_scoped(
        &self,
        actor: &access::Principal,
        id: String,
        lease: Option<&password::Lease>,
    ) -> Result<Option<String>> {
        let actor = actor.clone();
        let policy = self.policy.clone();
        let lease = lease.cloned();
        let shutdown = self.stop.subscribe();
        let completion = self.completion.clone();
        let events = self.events.clone();
        self.db
            .call(move |db| {
                let agent = db.agent(&id)?;
                let workspace = db.workspace(&agent.workspace_id)?;
                ensure!(
                    !workspace.archived && db.uncertain_rewind(&id)?.is_none(),
                    "agent unavailable"
                );
                let target = json!({"id":id,"agentId":id,"workspaceId":workspace.id});
                actor.check(policy.as_ref(), "connect", &Value::Null)?;
                actor.check(
                    policy.as_ref(),
                    "workspace.get",
                    &json!({"id":workspace.id,"workspaceId":workspace.id}),
                )?;
                for method in ["agent.get", "agent.archive", "archive_agent_request"] {
                    actor.check(policy.as_ref(), method, &target)?;
                }
                ensure!(
                    !*shutdown.borrow()
                        && lease.is_none_or(|rx| matches!(rx.has_changed(), Ok(false))),
                    "access changed"
                );
                if agent.archived && agent.archived_at.is_some() {
                    return Ok(agent.archived_at);
                }
                let (updated, descendants) = db.archive_agent_tree(&agent, |child, detach| {
                    let scope = json!({"id":child.id,"agentId":child.id,"workspaceId":child.workspace_id});
                    let workspace_scope = json!({"id":child.workspace_id,"workspaceId":child.workspace_id});
                    let action = if detach { "agent.detach.request" } else { "agent.archive" };
                    actor.check(policy.as_ref(), "workspace.get", &workspace_scope).is_ok()
                        && actor.check(policy.as_ref(), "agent.get", &scope).is_ok()
                        && actor.check(policy.as_ref(), action, &scope).is_ok()
                        && (detach || actor.check(policy.as_ref(), "archive_agent_request", &scope).is_ok())
                })?;
                completion.stop(&id);
                // Publish inside the accepted writer operation even if the requesting socket drops.
                Self::notify_agent_archive(&events, &id, &updated.workspace_id, true);
                for (child, archived) in descendants {
                    if archived {
                        completion.stop(&child.id);
                        Self::notify_agent_archive(&events, &child.id, &child.workspace_id, true);
                    } else {
                        let _ = events.send(json!({"agentId":child.id,"kind":"agent_detached"}));
                        let _ = events.send(json!({"workspaceChanged":child.workspace_id,"archiveChanged":"agents"}));
                    }
                }
                Ok(updated.archived_at)
            })
            .await
    }

    pub(super) async fn rename_project(&self, args: &Value) -> Result<Option<String>> {
        let id = string(args, "projectId")?;
        let name = args
            .get("customName")
            .context("missing project name")?
            .clone();
        let events = self.events.clone();
        self.db
            .call(move |db| {
                let project = db.rename_project(&id, &name)?;
                let _ = events.send(json!({"projectChanged":project.id}));
                Ok(project.custom_name)
            })
            .await
    }

    pub(super) async fn provider_context(
        &self,
        args: &Value,
    ) -> Result<pilsner_catalog::DiscoveryContext> {
        if let Some(wid) = args["workspaceId"].as_str() {
            let id = wid.to_owned();
            let ws = self.db.call(move |db| db.workspace(&id)).await?;
            ensure!(!ws.archived, "workspace archived");
            Ok(workspace_context(ws.cwd.into()))
        } else if let Some(path) = args["cwd"].as_str().filter(|p| !p.is_empty()) {
            let target = path.to_owned();
            let workspace = self
                .db
                .call(move |db| {
                    let active = db.workspaces(false)?.iter().any(|w| w.cwd == target);
                    ensure!(
                        active || db.projects()?.iter().any(|p| p.root == target),
                        "provider directory not registered"
                    );
                    Ok(active)
                })
                .await?;
            let mut ctx = discovery_context(path.into());
            ctx.workspace_scoped = workspace;
            Ok(ctx)
        } else {
            Ok(discovery_context(self.home.clone()))
        }
    }

    pub(super) async fn prepare_provider_refresh(&self, args: &Value) -> Result<ProviderRefresh> {
        ensure!(
            args.get("cwd")
                .is_none_or(|cwd| cwd.as_str().is_some_and(|p| !p.is_empty()))
                && args.get("workspaceId").is_none(),
            "invalid provider refresh scope"
        );
        let mut context = self.provider_context(args).await?;
        if let Some(cwd) = args["cwd"].as_str() {
            ensure!(
                tokio::fs::metadata(cwd)
                    .await
                    .is_ok_and(|metadata| metadata.is_dir()),
                "provider directory unavailable"
            );
        }
        let selected = args
            .get("providers")
            .cloned()
            .map(serde_json::from_value::<Vec<String>>)
            .transpose()?
            .filter(|providers| !providers.is_empty());
        explicit_refresh(&mut context, selected.as_deref());
        Ok((context, selected))
    }

    pub(super) async fn provider_snapshot(
        &self,
        args: &Value,
        discovery: Discovery,
    ) -> Result<pilsner_catalog::ProviderSnapshot> {
        let mut ctx = self.provider_context(args).await?;
        let request = args["requestId"].as_str().unwrap_or_default().to_owned();
        let settings = self.config.read().await;
        let catalog = settings.catalog.clone();
        let automatic = (discovery == Discovery::WarmConfigured).then(|| {
            settings
                .providers
                .iter()
                .filter(|(_, p)| p.probe && !p.disabled)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        });
        drop(settings);
        if let Some(selected) = automatic.filter(|selected| !selected.is_empty()) {
            return Ok(catalog
                .refresh_selected(&ctx, request, Some(&selected))
                .await);
        }
        if discovery == Discovery::Refresh {
            let selected: Option<Vec<String>> = args
                .get("providers")
                .filter(|v| !v.is_null())
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            explicit_refresh(&mut ctx, selected.as_deref());
            Ok(catalog
                .refresh_selected(&ctx, request, selected.as_deref())
                .await)
        } else {
            tokio::task::spawn_blocking(move || catalog.snapshot(&ctx, request))
                .await
                .map_err(Into::into)
        }
    }

    pub(super) async fn terminal(&self) -> Result<TerminalClient> {
        let _admission = self
            .terminal_admission
            .try_read()
            .context("terminal lifecycle is busy")?;
        ensure!(!*self.stop.borrow(), "daemon is stopping");
        let path = std::env::current_exe()?.with_file_name(format!(
            "pilsner-terminal-worker{}",
            std::env::consts::EXE_SUFFIX
        ));
        let record = self.home.join("runtime/worker.json");
        let client = {
            // A daemon can receive list, script and terminal requests at the
            // same time. Serialize only worker discovery/launch so they share
            // one authenticated record instead of spawning competing workers.
            let _launch = self.terminal_launch.lock().await;
            TerminalClient::ensure(&record, &path).await?
        };
        if self.observe_terminals(&client).await.is_err() {
            tracing::warn!("Terminal activity unavailable; will retry on next attachment");
        }
        Ok(client)
    }

    pub(super) async fn dispatch(
        self: &Arc<Self>,
        principal: &access::Principal,
        action: &str,
        args: Value,
        key: String,
    ) -> Result<Value> {
        if action == "agent.create" {
            return Box::pin(self.create_agent_with_attribution(principal, args, key, None)).await;
        }
        // Sending may start an actor synchronously on the first poll. Keep
        // the general dispatcher's stack frame out of both send paths.
        if action == "agent.send" {
            return Box::pin(self.dispatch_prompt(principal.clone(), args, key)).await;
        }
        if action == "agent.send.scoped" {
            return Box::pin(self.send_scoped(principal, args, key)).await;
        }
        // Pairing polls a complete TLS/WebSocket handshake. Keep that poll
        // outside the general dispatcher, including for a nested local read.
        if action == "mcp.host.read" {
            return Box::pin(self.mcp_host_read(principal, args, key))
                .await
                .map_err(|_| anyhow::anyhow!("paired host read unavailable"));
        }
        if action == "mcp.host.queue" {
            return tokio::time::timeout(
                std::time::Duration::from_secs(9),
                Box::pin(self.mcp_host_queue(principal, args, key)),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .context("paired queue admission not confirmed");
        }
        Box::pin(self.dispatch_other(principal, action, args, key)).await
    }

    // MCP and scoped launches go directly to creation. Re-entering the entire
    // dispatcher here can exhaust a Tokio worker stack on the first nested poll.
    pub(super) async fn create_agent_with_attribution(
        self: &Arc<Self>,
        principal: &access::Principal,
        args: Value,
        key: String,
        attribution: Option<mcp_create::Attribution>,
    ) -> Result<Value> {
        if key.starts_with("automation-") {
            principal.check(self.policy.as_ref(), "schedule/run-once", &args)?;
        }
        let args = if args.get("scheduleRun").is_some() {
            Box::pin(self.schedule_workspace(principal, args, &key)).await?
        } else {
            args
        };
        let grants = self.grants.clone();
        let principal = principal.clone();
        let opt = |key: &str| args[key].as_str().map(str::to_owned);
        let selected = requested_creation_id(&args, "requestedAgentId", valid_selected_agent_id)?;
        ensure!(
            ["parentId", "parentAgentId", "parent_id"]
                .iter()
                .all(|key| args[*key].is_null()),
            "agent parentage is assigned by the host"
        );
        ensure!(
            args.get("env").is_none(),
            "use a scoped run for environment settings"
        );
        let mcp_create::Attribution {
            parent_id,
            notify,
            environment,
            registration,
            hub_execution,
            delegation,
        } = attribution.unwrap_or_default();
        let provider = string(&args, "provider")?;
        let tool_policy = args
            .get("toolPolicy")
            .map(|value| permissions::creation_policy(self, &principal, value))
            .transpose()?;
        let mcp_servers = args
            .get("mcpServers")
            .filter(|v| !v.is_null())
            .map(mcp_servers)
            .transpose()?;
        let instructions = args
            .get("systemPrompt")
            .map(system_prompt)
            .transpose()?
            .map(str::to_owned);
        if instructions.is_some() {
            ensure!(
                self.config.read().await.catalog.enabled_adapter(&provider)
                    == Some(pilsner_catalog::Adapter::Codex),
                "system prompts are supported only by Codex"
            );
        }
        let parts = prompts::prepare(self, &principal, &args).await?;
        if !parts.images.is_empty() {
            prompts::check_adapter(&self.config.read().await.catalog, &provider)?;
        }
        let model = opt("model");
        let mode_id = opt("modeId");
        let thinking_option_id = crate::agent_config::choice(&args["thinkingOptionId"])?;
        let provider_options = if self.config.read().await.catalog.enabled_adapter(&provider)
            == Some(pilsner_catalog::Adapter::Mock)
        {
            provider_options::mock_from_draft(&args)?
        } else {
            provider_options::from_draft(&args)?
        };
        if !provider_options.is_empty() {
            let receipt_key = key.clone();
            // Replaying an accepted creation must not depend on a second
            // native probe. The creation transaction checks the complete digest.
            if !self
                .db
                .call(move |db| db.has_agent_receipt(&receipt_key))
                .await?
            {
                self.validate_options(
                    &principal,
                    &args,
                    &provider,
                    model.as_deref(),
                    &provider_options,
                )
                .await?;
            }
        }
        let title = opt("title")
            .or_else(|| {
                opt("prompt").and_then(|prompt| {
                    let line = prompt
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty())?;
                    Some(line.chars().take(60).collect())
                })
            })
            .or_else(|| (!parts.is_empty()).then(|| "Attached context".into()))
            .unwrap_or_else(|| "New conversation".into());
        let workspace = opt("workspaceId");
        let cwd = opt("cwd");
        let background = args["background"].as_bool().unwrap_or_default();
        let metadata = pilsner_storage::entity_metadata(&args["metadata"])?;
        let labels = pilsner_storage::agent_labels(&args["labels"])?;
        let prompt = opt("prompt").or_else(|| (!parts.is_empty()).then(String::new));
        let client_id = opt("clientMessageId");
        let start = prompt.is_some();
        let events = self.events.clone();
        let completion = self.completion.clone();
        let starts = self.creation_starts.clone();
        let wants_notice = notify.is_some();
        let child_delegations = self.child_delegations.clone();
        let child_launches = self.child_launches.clone();
        let policy = self.policy.clone();
        let (a, new) = self
            .db
            .call(move |db| {
                let identity = CreationIdentity {
                    key: &key,
                    requested: selected.as_deref(),
                };
                let replay = db.selected_agent_workspace(identity)?;
                let workspace_id = match (workspace, replay) {
                    (Some(w), Some(replay)) => {
                        ensure!(
                            w == replay.id,
                            "operation key already used for a different workspace"
                        );
                        w
                    }
                    (Some(w), None) => w,
                    (None, Some(replay)) => {
                        ensure!(
                            cwd.as_deref() == Some(replay.cwd.as_str()),
                            "operation key already used for a different workspace"
                        );
                        replay.id
                    }
                    (None, None) => {
                        let cwd = cwd.context("provide workspaceId or cwd")?;
                        let p = Path::new(&cwd);
                        ensure!(p.is_absolute() && p.is_dir(), "invalid cwd");
                        let git = p.join(".git").exists();
                        let project = register_project(db, &events, &cwd, git)?;
                        let ws = Workspace {
                            id: String::new(),
                            project_id: project.id,
                            name: name(&cwd),
                            cwd,
                            background,
                            archived: false,
                            kind: if git { "local_checkout" } else { "directory" }.into(),
                        };
                        let id = db.create_workspace(&format!("auto-{key}"), ws)?.id;
                        let _ = events.send(json!({"workspaceChanged":id}));
                        id
                    }
                };
                let permit = if let Some(notify) = &notify
                    && !db.has_agent_receipt(&key)?
                {
                    notify.check(db, &workspace_id)?;
                    Some(completion.reserve()?)
                } else {
                    None
                };
                let create = if hub_execution {
                    pilsner_storage::Store::create_hub_execution_agent
                } else {
                    pilsner_storage::Store::create_agent_with_id
                };
                let parent_source = delegation
                    .as_ref()
                    .map(|(grant, _)| grant.scope.source_workspace_id.as_str());
                let registered = || {
                    create(
                        db,
                        identity,
                        Agent {
                            id: String::new(),
                            workspace_id,
                            provider,
                            model,
                            mode_id,
                            thinking_option_id,
                            provider_options,
                            last_usage: None,
                            attention_reason: None,
                            attention_timestamp: None,
                            archived_at: None,
                            labels,
                            metadata,
                            title,
                            status: "idle".into(),
                            next_turn_pending: false,
                            session_id: None,
                            parent_id,
                            background,
                            archived: false,
                            created: String::new(),
                            updated: String::new(),
                        },
                        prompt.as_deref(),
                        client_id.as_deref(),
                        &parts,
                        pilsner_storage::LaunchSettings {
                            tool_policy: tool_policy.as_ref(),
                            instructions: instructions.as_deref(),
                            mcp_servers: mcp_servers.as_ref(),
                            environment: environment.as_ref(),
                            delegated_source_workspace: parent_source,
                        },
                    )
                };
                let (agent, created) = if let Some((grant, proof)) = &delegation {
                    child_delegations.with_grant(grant, || {
                        grant.scope.check_policy(&principal, policy.as_ref())?;
                        child_launches.with_proof(grant, proof, registered)
                    })?
                } else {
                    registered()?
                };
                let mut first_turn = None;
                if start && created {
                    let msg = db
                        .pending(&agent.id)?
                        .into_iter()
                        .next()
                        .context("initial message missing")?;
                    if let Some((notify, permit)) = notify.zip(permit) {
                        completion.register(notify, &agent.id, &msg.id, principal.clone(), permit);
                    }
                    if registration.is_some() {
                        first_turn = Some(starts.watch(&msg.id));
                    }
                    grants.assign_scoped(
                        &agent.id,
                        &msg.id,
                        principal,
                        delegation.map(|(grant, _)| (grant, agent.id.clone())),
                    );
                }
                if let Some(registration) = registration {
                    let _ = registration.send(wire::creation::Registered {
                        id: agent.id.clone(),
                        start: first_turn,
                    });
                }
                Ok((agent, created))
            })
            .await?;
        if new {
            let _ = self
                .events
                .send(json!({"agentId":a.id,"kind":"agent_created"}));
        }
        if start && new {
            self.queue_changed(&a.id);
            self.kick(a.clone()).await?
        }
        let mut result = json!(a);
        if new && start && wants_notice {
            result["completionRegistered"] = json!(true);
        }
        Ok(result)
    }

    async fn dispatch_prompt(
        self: &Arc<Self>,
        principal: access::Principal,
        mut args: Value,
        key: String,
    ) -> Result<Value> {
        if key.starts_with("automation-") {
            principal.check(self.policy.as_ref(), "schedule/run-once", &args)?;
        }
        if let Some(token) = args
            .as_object_mut()
            .and_then(|v| v.remove("scheduleDispatchToken"))
        {
            ensure!(
                matches!(
                    principal.origin,
                    access::Origin::Local
                        | access::Origin::ManagedLocal
                        | access::Origin::RecoveryLocal
                ),
                "local scheduler dispatch required"
            );
            let home = self.home.clone();
            let (label, args, key) = tokio::task::spawn_blocking(move || -> Result<_> {
                let token = token.as_str().context("invalid scheduler dispatch")?;
                let label =
                    pilsner_automation::Store::heartbeat_dispatch(&home, &key, token, &args)?;
                Ok((label, args, key))
            })
            .await??;
            Box::pin(self.scheduled_prompt_action(principal, &args, key, label)).await
        } else {
            self.prompt_action(principal, "agent.send", &args, key)
                .await
        }
    }

    async fn dispatch_other(
        self: &Arc<Self>,
        principal: &access::Principal,
        action: &str,
        args: Value,
        key: String,
    ) -> Result<Value> {
        if super::index::handles_rpc(action) {
            return self.index_rpc(action, &args).await;
        }
        if change_request_watches::handles(action) {
            return self.mcp_watch(principal, action, args).await;
        }
        if action == "agent.run" {
            // Managed checkout creation can re-enter dispatch for its initial agent.
            return Box::pin(self.run_agent(principal, args, key, false)).await;
        }
        if mcp_create::handles(action) {
            return Box::pin(self.mcp_create(principal, args, key)).await;
        }
        if mcp_actions::handles(action) {
            return self.mcp_agent_action(principal, action, args, key).await;
        }
        if mcp_permissions::handles(action) {
            return self.mcp_permission(principal, action, args).await;
        }
        if mcp_swarm_parent::handles(action) {
            return self.mcp_swarm_parent_review(principal, action, args).await;
        }
        if terminals::handles(action) {
            return self.terminal_tool(principal, action, args).await;
        }
        let principal = principal.clone();
        let opt = |key: &str| args[key].as_str().map(str::to_owned);
        let bool_opt = |key: &str| args[key].as_bool().unwrap_or_default();
        match action {
            "host.directory" => self.host_directory(&principal, &args).await,
            "script.list" => {
                self.script_inventory(&principal, string(&args, "workspaceId")?)
                    .await
            }
            "script.start" | "script.stop" => {
                let method = if action == "script.start" {
                    "workspace.script.start.request"
                } else {
                    "workspace.script.stop.request"
                };
                let mut request = args.clone();
                if let Some(params) = args.get("params") {
                    request["scriptName"] = params["scriptName"].clone();
                }
                self.script_action(&principal, method, &request, Some(&key))
                    .await
            }
            "provider.tools.list" | "provider.tools.models" | "provider.tools.inspect" => {
                self.provider_tool(&principal, action, &args).await
            }
            "provider.tools.profiles" => self.list_profiles(&principal, &args).await,
            "provider.usage" => self.usage_reports(args).await,
            "daemon.diagnostics" => self.diagnostics(&principal).await,
            "status" => Ok(
                json!({"status":"running","serverId":self.server_id,"version":env!("CARGO_PKG_VERSION"),"pid":std::process::id()}),
            ),
            "reload" => {
                let mut report = self.reload_config().await?;
                if args["details"] == true {
                    report["reloaded"] = json!(true);
                    if principal.origin == access::Origin::Local {
                        report["passwordConfigured"] =
                            json!(self.config.read().await.password_configured());
                    }
                    Ok(report)
                } else {
                    Ok(json!({"reloaded":true}))
                }
            }
            "tunnel.list" | "tunnel.open" | "tunnel.close" | "tunnel.status" => {
                let wid = string(&args, "workspaceId")?;
                let settings = self.config.read().await;
                let id = wid.clone();
                let ws = self.db.call(move |db| db.workspace(&id)).await?;
                ensure!(!ws.archived, "workspace is archived");
                let trusted = settings.trusted_workspaces.contains(&wid);
                let manager = &settings.tunnels;
                if action == "tunnel.list" {
                    return Ok(json!(manager.list(&wid, trusted)));
                }
                let profile = string(args.get("params").unwrap_or(&args), "profile")?;
                ensure!(trusted, "workspace is not trusted");
                match action {
                    "tunnel.open" => Ok(json!(manager.open(&wid, trusted, &profile).await?)),
                    "tunnel.close" => {
                        manager.close(&wid, &profile).await?;
                        Ok(json!({"closed":true}))
                    }
                    _ => Ok(json!(manager.status(&wid, &profile).await)),
                }
            }
            "provider.diagnostic" => {
                let report = self
                    .provider_diagnostic(&string(&args, "provider")?)
                    .await?;
                principal.check(self.policy.as_ref(), action, &args)?;
                Ok(report)
            }
            "provider.list" | "provider.refresh" => {
                let snapshot = self
                    .provider_snapshot(
                        &args,
                        if action == "provider.refresh" {
                            Discovery::Refresh
                        } else {
                            Discovery::Cached
                        },
                    )
                    .await?;
                let mut response = json!({"providers":snapshot.entries,"cwd":snapshot.cwd,"generatedAt":snapshot.generated_at});
                if let Some(rows) = response["providers"].as_array_mut() {
                    let config = self.config.read().await;
                    for (row, entry) in rows.iter_mut().zip(&snapshot.entries) {
                        if let Some(adapter) = provider_options::approval_adapter(
                            config.catalog.enabled_adapter(&entry.provider),
                        ) {
                            row["nativeApprovalAdapter"] = json!(adapter);
                        }
                        if let Some(models) = row["models"].as_array_mut() {
                            for (item, model) in models.iter_mut().zip(&entry.models) {
                                let controls = model.native_controls();
                                if controls.plan || !controls.tiers.is_empty() {
                                    let mut tiers = Vec::new();
                                    if !controls.tiers.is_empty() {
                                        tiers.push("default");
                                        tiers.extend(
                                            controls.tiers.iter().map(|tier| tier.id.as_str()),
                                        );
                                    }
                                    item["nativeOptions"] =
                                        json!({"plan_mode":controls.plan,"service_tier":tiers});
                                }
                            }
                        }
                    }
                }
                Ok(response)
            }
            action if pilsner_forge::ForgeBridge::rpc_access(action).is_some() => {
                let id = string(&args, "workspaceId")?;
                let (bridge, trusted) = {
                    let cfg = self.config.read().await;
                    (cfg.forge.clone(), cfg.trusted_workspaces.contains(&id))
                };
                let workspace = self.db.call(move |db| db.workspace(&id)).await?;
                ensure!(!workspace.archived, "workspace archived");
                pilsner_workspace_bridge::history::require_checkout_root(Path::new(&workspace.cwd))
                    .await?;
                let params = args.get("params").unwrap_or(&args);
                bridge
                    .rpc(Path::new(&workspace.cwd), action, params, trusted)
                    .await
            }
            "project.list" => Ok(json!(self.db.call(|db| db.projects()).await?)),
            "project.delete" => self.delete_project(&principal, &args, &key, false).await,
            "project.rename" => {
                let name = self.rename_project(&args).await?;
                Ok(json!({"projectId":args["projectId"],"name":name}))
            }
            "workspace.list" => {
                let archive = bool_opt("archived");
                Ok(json!(self.db.call(move |db| db.workspaces(archive)).await?))
            }
            "workspace.get" => {
                let id = string(&args, "id")?;
                self.db.call(move |db| db.workspace_record(&id)).await
            }
            "workspace.discover" | "workspace.inspect" | "agent.discover" => {
                let providers = if action == "agent.discover" {
                    Some(self.config.read().await.catalog.enabled_ids())
                } else {
                    None
                };
                let workspace = (action == "workspace.inspect")
                    .then(|| string(&args, "workspaceId"))
                    .transpose()?;
                let attention = crate::wire::directory::attention(self).await;
                let terminals = self.workspace_live_priorities().await;
                let path = self.home.join("data/pilsner.db");
                let permit = self
                    .archive_queries
                    .clone()
                    .try_acquire_owned()
                    .context("host read capacity reached")?;
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    Store::read_snapshot(&path, |db| match (providers, workspace) {
                        (Some(enabled), _) => db.automation_agents(&args, &attention, &enabled),
                        (None, Some(id)) => {
                            db.automation_workspace_with_activity(&id, &attention, &terminals)
                        }
                        (None, None) => {
                            db.automation_workspaces_with_activity(&args, &attention, &terminals)
                        }
                    })
                })
                .await?
            }
            "workspace.update" => {
                let id = string(&args, "workspaceId")?;
                let workspace = id.clone();
                let result = self
                    .db
                    .call(move |db| db.update_workspace_for_automation(&workspace, &args))
                    .await?;
                let _ = self.events.send(json!({"workspaceChanged":id}));
                Ok(result)
            }
            "agent.activity" => self.agent_activity(&principal, &args).await,
            "agent.status" | "agent.update" => {
                let identifier = string(&args, "agentId")?;
                let workspace = if action == "agent.status" || args.get("settings").is_some() {
                    crate::activity::workspace_scope(&args)?
                } else {
                    None
                };
                let (id, workspace_id) = self
                    .db
                    .call(move |db| {
                        let id = db.resolve_tool_agent(&identifier, workspace.as_deref())?;
                        let workspace_id = db.agent(&id)?.workspace_id;
                        Ok((id, workspace_id))
                    })
                    .await?;
                let mut scope = args.clone();
                scope["agentId"] = json!(id);
                scope["id"] = json!(id);
                scope["workspaceId"] = json!(workspace_id);
                principal.check(self.policy.as_ref(), action, &scope)?;
                if action == "agent.status" {
                    let snapshot = crate::wire::automation_agent_snapshot(self, id).await?;
                    let status = &snapshot["status"];
                    Ok(json!({"status":status,"snapshot":snapshot}))
                } else {
                    ensure!(
                        args.as_object()
                            .is_some_and(|object| object.keys().all(|field| matches!(
                                field.as_str(),
                                "agentId"
                                    | "name"
                                    | "labels"
                                    | "settings"
                                    | "callerAgentId"
                                    | "workspaceId"
                            ))),
                        "unsupported agent update fields"
                    );
                    ensure!(
                        args.get("workspaceId").is_none() || args.get("settings").is_some(),
                        "workspace scope requires agent settings"
                    );
                    ensure!(
                        args["labels"].as_object().is_none_or(|labels| labels
                            .keys()
                            .all(|key| !key.trim().to_ascii_lowercase().starts_with("paseo."))),
                        "reserved agent labels cannot be changed"
                    );
                    if args.get("settings").is_some() {
                        self.configure_automation_agent(&principal, &id, args)
                            .await?;
                    } else {
                        let agent = id.clone();
                        self.db
                            .call(move |db| db.update_agent_for_automation(&agent, &args))
                            .await?;
                        let _ = self
                            .events
                            .send(json!({"agentId":id,"kind":"agent_configured"}));
                    }
                    Ok(json!({"success":true}))
                }
            }
            "workspace.rename" | "workspace.pin" => {
                let id = string(&args, "workspaceId")?;
                let (method, field) = if action == "workspace.rename" {
                    ("workspace.title.set.request", "title")
                } else {
                    ("workspace.pin.set.request", "pinnedAt")
                };
                let wid = id.clone();
                let next = self
                    .db
                    .call(move |db| db.annotate_workspace(&wid, method, &args))
                    .await?;
                let _ = self.events.send(json!({"workspaceChanged":id}));
                Ok(json!({"workspaceId":id,(field):next}))
            }
            "workspace.archive" | "workspace.restore" => {
                let id = string(&args, "id")?;
                let archive = action.ends_with("archive");
                let mut ports = self.script_ports.lock().await;
                self.setup_runs.ensure_idle(&id).await?;
                if !archive {
                    let key = id.clone();
                    let workspace = self.db.call(move |db| db.workspace(&key)).await?;
                    principal.check(self.policy.as_ref(), "workspace.restore",
                        &json!({"id":workspace.id,"workspaceId":workspace.id,"projectId":workspace.project_id,"cwd":workspace.cwd}))?;
                    let recovered =
                        crate::workspace_actions::retirement::restore(self, &principal, &workspace)
                            .await?;
                    if !recovered {
                        let path = Path::new(&workspace.cwd);
                        if matches!(workspace.kind.as_str(), "directory" | "local_checkout") {
                            let host = tokio::fs::canonicalize(&self.home).await?;
                            let current = crate::workspace_actions::directory(path, &host)
                                .await
                                .context("restore the workspace directory before unarchiving")?;
                            ensure!(
                                current == path,
                                "workspace directory resolves to a different path"
                            );
                            crate::workspace_actions::require_readable_folder(&current).await?;
                        } else {
                            ensure!(
                                tokio::fs::metadata(path)
                                    .await
                                    .is_ok_and(|info| info.is_dir()),
                                "restore the workspace directory before unarchiving"
                            );
                        }
                    }
                }
                if archive {
                    ensure!(
                        !self.script_runs(&id).await?.iter().any(|r| r.running),
                        "stop active workspace scripts before archiving"
                    );
                    ports.clear(&id);
                }
                let indexed = id.clone();
                let completion = self.completion.clone();
                let actor = principal.clone();
                let policy = self.policy.clone();
                let (archived_at, agents) = self
                    .db
                    .call(move |db| {
                        if archive {
                            let workspace = db.workspace(&id)?;
                            let result = db.archive_workspace_with_agents(&id, |agent| {
                                let target = json!({"id":agent,"agentId":agent,"workspaceId":id,
                                    "projectId":workspace.project_id,"cwd":workspace.cwd});
                                actor.check(policy.as_ref(), "agent.archive", &target)
                            })?;
                            completion.archive_workspace(&id);
                            Ok(result)
                        } else {
                            Ok((db.archive_workspace(&id, false)?, Vec::new()))
                        }
                    })
                    .await?;
                if archive {
                    self.config
                        .write()
                        .await
                        .tunnels
                        .close_workspace(&indexed)
                        .await;
                    self.index.evict(&indexed).await?;
                }
                let _ = self
                    .events
                    .send(json!({"workspaceChanged":indexed,"archiveChanged":"workspaces"}));
                for agent in &agents {
                    let _ = self
                        .events
                        .send(json!({"agentId":agent,"kind":"agent_archived"}));
                }
                // Restore updates the workspace's archive head in the database
                // without returning individual agents. Wake its subscribers too.
                if !archive || !agents.is_empty() {
                    let _ = self
                        .events
                        .send(json!({"workspaceChanged":indexed,"archiveChanged":"agents"}));
                }
                if !archive {
                    let workspace = indexed.clone();
                    let project = self
                        .db
                        .call(move |db| Ok(db.workspace(&workspace)?.project_id))
                        .await?;
                    let _ = self
                        .events
                        .send(json!({"projectChanged":project,"registered":true}));
                }
                Ok(json!({"archived":archive,"archivedAt":archived_at}))
            }
            "workspace.create" | "project.create" => {
                let requested_cwd = string(&args, "cwd")?;
                let p = Path::new(&requested_cwd);
                ensure!(
                    p.is_absolute() && p.is_dir(),
                    "directory must exist on the host"
                );
                let canonical = p.canonicalize()?;
                let cwd = canonical
                    .to_str()
                    .context("Directory path is not UTF-8")?
                    .to_owned();
                if cwd != requested_cwd {
                    let mut resolved = args.clone();
                    resolved["cwd"] = json!(cwd);
                    principal.check(self.policy.as_ref(), action, &resolved)?;
                }
                let p = canonical.as_path();
                ensure!(
                    !crate::workspace_actions::retirement::is_retained_path(&self.home, p),
                    "retained checkout paths are reserved for the original workspace"
                );
                let git = p.join(".git").exists();
                let override_name = pilsner_storage::normalized_title(&args["name"])?;
                let title = override_name.clone().unwrap_or_else(|| name(&cwd));
                let metadata = args["metadata"].clone();
                let background = bool_opt("background");
                let project = action == "project.create";
                let host = tokio::fs::canonicalize(&self.home).await?;
                crate::workspace_actions::require_private_separation(p, &host)?;
                crate::workspace_actions::require_readable_folder(p).await?;
                let selected = requested_creation_id(
                    &args,
                    "requestedWorkspaceId",
                    valid_selected_workspace_id,
                )?;
                ensure!(
                    !project || selected.is_none(),
                    "project.create cannot select a workspace ID"
                );
                let project_id = args
                    .get("projectId")
                    .map(|id| {
                        ensure!(
                            !project,
                            "project.create does not select an existing project"
                        );
                        let id = id.as_str().context("invalid project ID")?;
                        ensure!(
                            !id.is_empty()
                                && id.len() <= 256
                                && id.trim() == id
                                && !id.chars().any(char::is_control),
                            "invalid project ID"
                        );
                        Ok::<_, anyhow::Error>(id.to_owned())
                    })
                    .transpose()?;
                let events = self.events.clone();
                let result = self
                    .db
                    .call(move |db| {
                        if project {
                            let (project, new) = db.add_project(&key, &cwd, &name(&cwd), git)?;
                            if new {
                                let _ = events
                                    .send(json!({"projectChanged":project.id,"registered":true}));
                            }
                            return Ok(json!(project));
                        }
                        let directory_name = name(&cwd);
                        let ws = Workspace {
                            id: String::new(),
                            project_id: project_id.unwrap_or_default(),
                            cwd,
                            name: title,
                            background,
                            archived: false,
                            kind: if git { "local_checkout" } else { "directory" }.into(),
                        };
                        let (workspace, changed) = db.create_local_workspace_with_id(
                            CreationIdentity {
                                key: &key,
                                requested: selected.as_deref(),
                            },
                            ws,
                            override_name,
                            &metadata,
                            None,
                            &directory_name,
                        )?;
                        if changed {
                            let _ = events.send(
                                json!({"projectChanged":workspace.project_id,"registered":true}),
                            );
                        }
                        Ok(json!(workspace))
                    })
                    .await?;
                if !project {
                    let _ = self.events.send(json!({"workspaceChanged":result["id"]}));
                }
                Ok(result)
            }
            "agent.list" => {
                let archive = bool_opt("archived");
                Ok(json!(self.db.call(move |db| db.agents(archive)).await?))
            }
            "agent.sessions" => self.recent_sessions(&principal, args, false).await,
            "agent.import" => Ok(json!(
                self.import_agent(&principal, args, key, false).await?
            )),
            "agent.get" => {
                let id = string(&args, "id")?;
                let agent = self.db.call(move |db| db.agent(&id)).await?;
                let steering = matches!(
                    self.config
                        .read()
                        .await
                        .catalog
                        .enabled_adapter(&agent.provider),
                    Some(pilsner_catalog::Adapter::Pi | pilsner_catalog::Adapter::Omp)
                );
                let mut response = json!(agent);
                if steering {
                    response["busySteering"] = json!(true);
                }
                Ok(response)
            }
            "agent.configure" => self.configure_agent(&principal, &args).await,
            "agent.rewind" | "agent.rewind.status" | "agent.rewind.keep-original" => {
                self.rewind(&principal, action, &args, &key).await
            }
            crate::wire::swarm::schedule::DISPATCH => {
                let mut args = args;
                let token = args
                    .as_object_mut()
                    .and_then(|o| o.remove("scheduleDispatchToken"))
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .context("missing scheduler dispatch token")?;
                crate::wire::swarm::schedule::dispatch(self, &principal, args, key, token).await
            }
            "experiment.schedule.dispatch" => {
                ensure!(
                    crate::wire::experiments::schedule_owner(self, &principal),
                    "experiment scheduling requires the authenticated local owner"
                );
                let mut args = args;
                let token = args
                    .as_object_mut()
                    .and_then(|o| o.remove("scheduleDispatchToken"))
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .context("missing scheduler dispatch token")?;
                let check = args.clone();
                let home = self.home.clone();
                let dispatch_key = key.clone();
                let expires = tokio::task::spawn_blocking(move || {
                    pilsner_automation::Store::experiment_dispatch(
                        &home,
                        &dispatch_key,
                        &token,
                        &check,
                    )
                })
                .await??;
                crate::wire::experiments::launch_schedule(self, &principal, args, &key, expires)
                    .await
            }
            "permission.list" => {
                ensure!(
                    principal.can_review_provider_requests(),
                    "Provider approvals are unavailable on this connection."
                );
                let id = string(&args, "id")?;
                Ok(json!(self.pending_permissions(&id).await))
            }
            "permission.resolve" => {
                ensure!(
                    principal.can_review_provider_requests(),
                    "Provider approvals are unavailable on this connection."
                );
                let id = string(&args, "id")?;
                let request = string(&args, "requestId")?.parse()?;
                self.resolve(
                    &id,
                    request,
                    serde_json::from_value::<pilsner_runtime::PermissionChoice>(
                        args["choice"].clone(),
                    )?
                    .into(),
                )
                .await?;
                Ok(json!({"resolved":true,"requestId":request}))
            }
            "agent.logs.resolve" => {
                let request = args.as_object().context("invalid scoped logs request")?;
                ensure!(
                    request
                        .keys()
                        .all(|key| matches!(key.as_str(), "agent" | "workspace" | "args")),
                    "invalid scoped logs request"
                );
                let selection = args["args"]
                    .as_object()
                    .context("invalid scoped logs selection")?;
                ensure!(
                    selection
                        .keys()
                        .all(|key| matches!(key.as_str(), "id" | "since")),
                    "invalid scoped logs selection"
                );
                let id = string(&args["args"], "id")?;
                let binding = |key: &str| -> Result<Option<String>> {
                    request
                        .get(key)
                        .map(|v| {
                            v.as_str()
                                .filter(|s| {
                                    !s.trim().is_empty()
                                        && s.trim() == *s
                                        && s.len() <= 256
                                        && !s.chars().any(char::is_control)
                                })
                                .with_context(|| format!("invalid {key} launch scope"))
                                .map(str::to_owned)
                        })
                        .transpose()
                };
                let mut workspace = binding("workspace")?;
                let caller = binding("agent")?;
                let since = selection
                    .get("since")
                    .map(|since| {
                        let supplied = since
                            .as_str()
                            .filter(|s| s.len() <= 80)
                            .context("invalid --since timestamp")?;
                        let time = chrono::DateTime::parse_from_rfc3339(supplied)
                            .context("invalid --since timestamp; use RFC 3339")?;
                        Ok::<_, anyhow::Error>(
                            time.with_timezone(&chrono::Utc)
                                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
                        )
                    })
                    .transpose()?;
                let policy = self.policy.clone();
                self.db.call(move |db| {
                    if let Some(caller) = caller {
                        let record = db.agent(&caller).context("unknown launch agent")?;
                        ensure!(!record.archived && workspace.as_ref().is_none_or(|id| *id == record.workspace_id),
                            "launch agent is outside the inherited workspace");
                        principal.check(policy.as_ref(), "agent.get", &json!({"id":record.id,"agentId":record.id,"workspaceId":record.workspace_id}))?;
                        workspace = Some(record.workspace_id);
                    }
                    if let Some(workspace) = &workspace {
                        ensure!(!db.workspace(workspace)?.archived, "launch workspace is archived");
                    }
                    let id = db.resolve_tool_agent(&id, workspace.as_deref())?;
                    let agent = db.agent(&id)?;
                    let scope = json!({"id":id,"agentId":id,"workspaceId":agent.workspace_id});
                    principal.check(policy.as_ref(), "agent.get", &scope)?;
                    principal.check(policy.as_ref(), "agent.logs", &scope)?;
                    Ok(json!({"id":id,"since":since}))
                }).await
            }
            "agent.logs" => {
                let id = string(&args, "id")?;
                let after = args["after"].as_i64().unwrap_or_default();
                let limit = args["limit"].as_u64().unwrap_or(250) as usize;
                Ok(json!(
                    self.db
                        .call(move |db| {
                            db.agent(&id)?;
                            db.legacy_timeline(&id, after, limit)
                        })
                        .await?
                ))
            }
            "agent.reload" => self.reload_agent(&principal, args, false).await,
            "agent.delete" => self.delete_agent(&principal, &args, key, false).await,
            method if agent_lifecycle::handles(method) => {
                self.agent_lifecycle(&principal, method, args).await
            }
            "agent.stop" => {
                let id = string(&args, "id")?;
                Ok(json!({"stopped":self.stop_agent(&id, None).await?}))
            }
            "queue.list" => {
                let id = string(&args, "id")?;
                Ok(json!(
                    self.db
                        .call(move |db| {
                            db.queue_revision(&id)?;
                            db.pending(&id)
                        })
                        .await?
                ))
            }
            "queue.edit" | "queue.remove" | "queue.promote" => {
                let result = self.prompt_action(principal, action, &args, key).await?;
                ensure!(result["ok"] == true, "message is no longer queued");
                Ok(json!({"ok":true}))
            }
            "agent.archive" => {
                let id = string(&args, "id")?;
                let archived_at = self.archive_agent_scoped(&principal, id, None).await?;
                Ok(json!({"archived":true,"archivedAt":archived_at}))
            }
            "agent.restore" => {
                let id = string(&args, "id")?;
                let changed = id.clone();
                let updated = self.db.call(move |db| db.archive_agent(&id, false)).await?;
                self.publish_agent_archive(&changed, &updated.workspace_id, false);
                Ok(json!({"archived":false,"archivedAt":updated.archived_at}))
            }
            "terminal.list" => Ok(json!(self.terminal().await?.list().await?)),
            "terminal.create" => {
                let cwd = PathBuf::from(string(&args, "cwd")?);
                ensure!(
                    cwd.is_absolute() && cwd.is_dir(),
                    "invalid terminal directory"
                );
                let program = opt("program").unwrap_or_else(|| {
                    if cfg!(windows) {
                        "cmd.exe".into()
                    } else {
                        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
                    }
                });
                let rows = u16::try_from(args["rows"].as_u64().unwrap_or(24))?;
                let cols = u16::try_from(args["cols"].as_u64().unwrap_or(100))?;
                let argv = opt("command")
                    .map(|cmd| {
                        vec![
                            if cfg!(windows) {
                                "/C".into()
                            } else {
                                "-c".into()
                            },
                            cmd,
                        ]
                    })
                    .unwrap_or_default();
                let info = self
                    .terminal()
                    .await?
                    .create(CreateTerminal {
                        default_colors: None,
                        cwd,
                        program: program.into(),
                        args: argv,
                        env: Default::default(),
                        rows,
                        cols,
                    })
                    .await?;
                Ok(json!(info))
            }
            "terminal.input" | "terminal.resize" | "terminal.close" | "terminal.capture" => {
                let id = string(&args, "id")?;
                let client = if action == "terminal.capture" {
                    let client = self
                        .existing_worker()
                        .await?
                        .context("terminal worker unavailable")?;
                    let terminal = client
                        .list()
                        .await?
                        .into_iter()
                        .find(|terminal| terminal.id == id)
                        .context("terminal not found")?;
                    let (cached_workspace, _) = self.terminals.metadata(&id);
                    if let Some(workspace_id) = terminal.workspace.or(cached_workspace) {
                        let w = self.db.call(move |db| db.workspace(&workspace_id)).await?;
                        ensure!(
                            !w.archived && terminal.cwd.starts_with(&w.cwd),
                            "terminal not found"
                        );
                        principal.check(
                            self.policy.as_ref(),
                            "workspace.get",
                            &json!({"id":w.id,"workspaceId":w.id,"cwd":w.cwd}),
                        )?;
                        principal.check(
                            self.policy.as_ref(),
                            action,
                            &json!({"id":id,"terminalId":id,"workspaceId":w.id,"cwd":terminal.cwd}),
                        )?;
                    }
                    client
                } else {
                    self.terminal().await?
                };
                match action {
                    "terminal.input" => {
                        client
                            .input(&id, string(&args, "text")?.into_bytes())
                            .await?
                    }
                    "terminal.resize" => {
                        client
                            .resize(
                                &id,
                                u16::try_from(args["rows"].as_u64().context("missing rows")?)?,
                                u16::try_from(args["cols"].as_u64().context("missing cols")?)?,
                            )
                            .await?
                    }
                    "terminal.close" => client.close(&id).await?,
                    _ => {
                        let view = client.replay(&id).await?;
                        return Ok(
                            json!({"revision":view.revision,"text":String::from_utf8_lossy(&view.ansi)}),
                        );
                    }
                }
                Ok(json!({"ok":true}))
            }
            cmd if ["git.", "worktree.", "file.", "script.", "service."]
                .iter()
                .any(|s| cmd.starts_with(s)) =>
            {
                let id = string(&args, "workspaceId")?;
                let mut params = args["params"].clone();
                if params.is_null() {
                    params = json!({});
                }
                let trusted = self.config.read().await.trusted_workspaces.contains(&id);
                params
                    .as_object_mut()
                    .context("params must be an object")?
                    .insert("trusted".into(), json!(trusted));
                let ws = self.db.call(move |db| db.workspace(&id)).await?;
                ensure!(!ws.archived, "workspace is archived");
                pilsner_workspaces::execute(Path::new(&ws.cwd), cmd, params).await
            }
            _ => anyhow::bail!("unsupported action: {action}"),
        }
    }
}

#[cfg(test)]
mod mcp_server_tests {
    use super::*;
    #[test]
    fn accepts_local_http_and_stdio_servers() {
        let value = json!({"local":{"type":"http","url":"http://127.0.0.1:8123/mcp"},"tool":{"type":"stdio","command":"/usr/bin/tool","args":["--safe"]}});
        assert!(mcp_servers(&value).is_ok());
    }
    #[test]
    fn rejects_remote_plain_http_and_unbounded_names() {
        assert!(mcp_servers(&json!({"x":{"type":"http","url":"http://example.com/mcp"}})).is_err());
        assert!(mcp_servers(&json!({"bad\n":{"type":"stdio","command":"tool"}})).is_err());
    }
}
