//! Attach an existing provider thread without starting a turn or replaying its effects.
use super::*;
use crate::access::{AccessPolicy, Origin, Principal};
use pilsner_storage::{Agent, SavedCodexTurn, Workspace};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    #[serde(alias = "providerId")]
    provider: String,
    #[serde(alias = "providerHandleId")]
    session_id: String,
    cwd: String,
    workspace_id: Option<String>,
    #[serde(default)]
    labels: Value,
    #[serde(default)]
    new_workspace: bool,
}

fn target(db: &Store, cwd: &str, workspace_id: Option<&str>) -> Result<Workspace> {
    if let Some(id) = workspace_id {
        let workspace = db.workspace(id)?;
        ensure!(
            !workspace.archived && workspace.cwd == cwd,
            "Import workspace does not match"
        );
        return Ok(workspace);
    }
    let mut matching = db.index_scopes(Some(cwd), 2)?;
    ensure!(
        !matching.is_empty(),
        "Register the checkout as a workspace before importing"
    );
    ensure!(
        matching.len() == 1,
        "Multiple open workspaces use this directory; select a workspace"
    );
    Ok(matching.remove(0))
}

fn authorize(
    actor: &Principal,
    policy: &dyn AccessPolicy,
    scope: &Value,
    graphical: bool,
) -> Result<()> {
    if graphical {
        actor
            .check(policy, "import_agent_request", scope)
            .context("Agent import denied")?;
    }
    if scope["newWorkspace"] == true {
        actor
            .check(policy, "workspace.create", scope)
            .context("Agent import denied")?;
    }
    for method in ["agent.import", "agent.create", "agent.history.read"] {
        actor
            .check(policy, method, scope)
            .context("Agent import denied")?;
    }
    Ok(())
}

mod discovery;

impl Host {
    async fn import_directory(&self, path: &str) -> Result<String> {
        ensure!(
            Path::new(path).is_absolute() && path.len() <= 8192,
            "Invalid import directory"
        );
        let cwd = tokio::fs::canonicalize(path)
            .await
            .context("Import directory is unavailable")?;
        ensure!(
            !cwd.starts_with(&self.home),
            "Cannot import into private host state"
        );
        let cwd = cwd
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Invalid import directory"))?;
        Ok(cwd)
    }

    async fn import_launch(
        &self,
        provider: &str,
        cwd: &str,
        session_id: Option<String>,
    ) -> Result<(pilsner_providers::LaunchRequest, Arc<()>)> {
        let config = self.config.read().await;
        let timeout = config
            .providers
            .get(provider)
            .and_then(|config| config.timeout_seconds)
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(15))
            .min(Duration::from_secs(15));
        let mut launch = config.catalog.launch(
            provider,
            cwd,
            "",
            &pilsner_catalog::LaunchOptions {
                model: None,
                mode_id: None,
                session_id,
                timeout: Some(timeout),
            },
        )?;
        if provider == "opencode" {
            ensure!(
                launch.provider == pilsner_providers::Provider::OpenCode,
                "OpenCode native import requires the OpenCode adapter"
            );
            // History commands use the account's base arguments. Turn mode
            // flags such as --agent apply only to the run subcommand.
            launch.args = config
                .providers
                .get(provider)
                .map(|p| p.args.clone())
                .unwrap_or_default();
        }
        Ok((launch, config.launch_revision.clone()))
    }

    pub(super) async fn import_agent(
        &self,
        actor: &Principal,
        input: Value,
        key: String,
        graphical: bool,
    ) -> Result<Agent> {
        ensure!(
            actor.origin == Origin::Local && !self.remote_listener,
            "Native session import requires a local owner on a loopback host"
        );
        let _permit = self
            .agent_imports
            .try_acquire()
            .context("Agent imports are busy")?;
        let request: Request =
            serde_json::from_value(input).context("Invalid session import request")?;
        ensure!(
            matches!(request.provider.as_str(), "codex" | "opencode"),
            "Unsupported native history provider"
        );
        let fresh = request.new_workspace;
        ensure!(
            !fresh || request.provider == "codex",
            "Register the checkout before importing an OpenCode session"
        );
        ensure!(
            !fresh || request.workspace_id.is_none(),
            "Select one workspace placement"
        );
        let cwd = self.import_directory(&request.cwd).await?;
        let selection = request.workspace_id;
        let labels = pilsner_storage::agent_labels(&request.labels)?;
        let lookup = key.clone();
        let find = cwd.clone();
        let selected = selection.clone();
        let (mut candidate, existing, project) = self
            .db
            .call(move |db| {
                let (workspace_id, project) = if fresh {
                    let project = db
                        .settings_project(&find)?
                        .context("Register the active project root before importing")?;
                    (pilsner_domain::id("ws"), Some(project))
                } else {
                    let selected = match selected {
                        Some(id) => Some(id),
                        None => db.native_import_workspace_id(&request.provider, &lookup)?,
                    };
                    (target(db, &find, selected.as_deref())?.id, None)
                };
                let candidate = Agent {
                    id: String::new(),
                    workspace_id,
                    provider: request.provider,
                    session_id: Some(request.session_id),
                    model: None,
                    mode_id: None,
                    thinking_option_id: None,
                    provider_options: Default::default(),
                    last_usage: None,
                    attention_reason: None,
                    attention_timestamp: None,
                    archived_at: None,
                    labels,
                    metadata: Default::default(),
                    title: String::new(),
                    status: "idle".into(),
                    next_turn_pending: false,
                    parent_id: None,
                    background: false,
                    archived: false,
                    created: String::new(),
                    updated: String::new(),
                };
                let receipt = if let Some(project) = &project {
                    db.codex_new_workspace_import_receipt(&lookup, &candidate, project, &find)?
                } else {
                    db.native_import_receipt(&lookup, &candidate)?
                };
                if let Some(agent) = &receipt {
                    let workspace = target(db, &find, Some(&agent.workspace_id))?;
                    ensure!(
                        project
                            .as_ref()
                            .is_none_or(|id| *id == workspace.project_id),
                        "Import project changed"
                    );
                }
                Ok((candidate, receipt, project))
            })
            .await?;
        let mut scope =
            json!({"provider":candidate.provider,"workspaceId":candidate.workspace_id,"cwd":cwd});
        if let Some(project) = &project {
            scope["projectId"] = json!(project);
            scope["newWorkspace"] = json!(true);
        }
        if let Some(agent) = existing {
            scope["workspaceId"] = json!(agent.workspace_id);
            scope["model"] = json!(agent.model);
            authorize(actor, self.policy.as_ref(), &scope, graphical)?;
            actor
                .check(
                    self.policy.as_ref(),
                    "agent.get",
                    &json!({"id":agent.id,"workspaceId":agent.workspace_id}),
                )
                .context("Agent import denied")?;
            return Ok(agent);
        }
        let (launch, revision) = self
            .import_launch(&candidate.provider, &cwd, candidate.session_id.clone())
            .await?;
        scope["model"] = json!(launch.model);
        authorize(actor, self.policy.as_ref(), &scope, graphical)?;
        let mut stop = self.stop.subscribe();
        let history = async {
            if candidate.provider == "opencode" {
                let (title, turns) = pilsner_providers::opencode::read_import(
                    &launch,
                    candidate
                        .session_id
                        .as_deref()
                        .context("Missing session ID")?,
                )
                .await
                .context("Could not verify the saved OpenCode session and checkout")?;
                Ok::<_, anyhow::Error>((
                    Some(title),
                    turns
                        .into_iter()
                        .map(|turn| SavedCodexTurn {
                            id: turn.id,
                            prompt: turn.prompt,
                            response: turn.response,
                            summaries: vec![],
                        })
                        .collect::<Vec<_>>(),
                ))
            } else {
                let history = pilsner_providers::read_codex_import(launch)
                    .await
                    .map_err(|_| {
                        anyhow::anyhow!("Could not verify the saved Codex thread and workspace")
                    })?;
                Ok((
                    None,
                    history
                        .into_iter()
                        .map(|turn| SavedCodexTurn {
                            id: turn.id,
                            prompt: turn.prompt,
                            response: turn.response,
                            summaries: turn.summaries,
                        })
                        .collect(),
                ))
            }
        };
        let (title, saved) = tokio::select! {
            biased;
            _ = stop.wait_for(|stopping| *stopping) => anyhow::bail!("Host is shutting down"),
            result = history => result?,
        };
        if let Some(title) = title {
            candidate.title = title;
        }
        let settings = self.config.read().await;
        ensure!(
            Arc::ptr_eq(&settings.launch_revision, &revision),
            "Provider configuration changed"
        );
        let actor = actor.clone();
        let policy = self.policy.clone();
        let events = self.events.clone();
        self.db
            .call(move |db| {
                authorize(&actor, policy.as_ref(), &scope, graphical)?;
                let (agent, created) = if let Some(project) = &project {
                    db.import_codex_history_new_workspace(&key, candidate, project, &cwd, &saved)?
                } else {
                    let workspace = target(db, &cwd, selection.as_deref())?;
                    ensure!(
                        workspace.id == candidate.workspace_id,
                        "Import workspace changed"
                    );
                    db.import_native_history(&key, candidate, &saved)?
                };
                if !created {
                    // A concurrent identical import can win with another provisional ID.
                    scope["workspaceId"] = json!(agent.workspace_id);
                    authorize(&actor, policy.as_ref(), &scope, graphical)?;
                    actor
                        .check(
                            policy.as_ref(),
                            "agent.get",
                            &json!({"id":agent.id,"workspaceId":agent.workspace_id}),
                        )
                        .context("Agent import denied")?;
                }
                if created {
                    if fresh {
                        let _ = events.send(json!({"workspaceChanged":agent.workspace_id}));
                    }
                    let _ = events.send(json!({"agentId":agent.id,"kind":"agent_created"}));
                }
                Ok(agent)
            })
            .await
    }
}
