//! Resolve local launch context before using the durable agent creation path.
use super::{access::Origin, access::Principal, *};
use crate::dispatch::discovery_context;
use pilsner_storage::Agent;
use std::collections::BTreeMap;

pub(super) fn handles(action: &str) -> bool {
    action == "mcp.agent.create"
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    workspace: Option<String>,
    agent: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "delegationToken")]
    delegation_token: Option<String>,
    args: Value,
}

/// Values derived from a resolved launch, separate from public create arguments.
#[derive(Default)]
pub(super) struct Attribution {
    pub(super) registration: Option<oneshot::Sender<wire::creation::Registered>>,
    pub(super) parent_id: Option<String>,
    pub(super) notify: Option<agent_completion::Request>,
    pub(super) environment: Option<BTreeMap<String, String>>,
    pub(super) hub_execution: bool,
    pub(super) delegation: Option<(child_delegation::Grant, child_delegation::LaunchProof)>,
}

impl Attribution {
    fn child(
        parent: Agent,
        notifying: bool,
        delegation: Option<(child_delegation::Grant, child_delegation::LaunchProof)>,
    ) -> Self {
        Self {
            notify: notifying.then(|| {
                agent_completion::Request::from_child(
                    &parent,
                    delegation.as_ref().map(|(grant, _)| grant.clone()),
                )
            }),
            delegation,
            parent_id: Some(parent.id),
            environment: None,
            registration: None,
            hub_execution: false,
        }
    }
}

// Only individual project settings can be supplied by a run. Executable lookup,
// profile selection and host-generated launch bindings stay with the owner.
fn run_environment(value: &Value) -> Result<BTreeMap<String, String>> {
    let fields = value.as_object().context("invalid agent environment")?;
    ensure!(
        !fields.is_empty() && fields.len() <= 100 && serde_json::to_vec(value)?.len() <= 64 * 1024,
        "invalid agent environment size"
    );
    let mut result = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for (name, value) in fields {
        let upper = name.to_ascii_uppercase();
        ensure!(
            name.len() <= 128
                && name
                    .as_bytes()
                    .first()
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                && seen.insert(upper.clone()),
            "invalid or ambiguous environment name"
        );
        ensure!(
            !matches!(
                upper.as_str(),
                "PATH"
                    | "HOME"
                    | "USERPROFILE"
                    | "SYSTEMROOT"
                    | "COMSPEC"
                    | "APPDATA"
                    | "LOCALAPPDATA"
                    | "TEMP"
                    | "TMP"
                    | "TMPDIR"
                    | "SHELL"
                    | "BASH_ENV"
                    | "ENV"
                    | "IFS"
                    | "NODE_OPTIONS"
                    | "NODE_PATH"
                    | "PYTHONPATH"
                    | "PYTHONHOME"
                    | "RUBYOPT"
                    | "PERL5OPT"
                    | "RUSTC_WRAPPER"
                    | "CARGO_HOME"
                    | "RUSTUP_HOME"
            ) && ![
                "PILSNER_",
                "PASEO_",
                "XDG_",
                "LD_",
                "DYLD_",
                "GIT_",
                "SSH_",
                "CODEX_",
                "CLAUDE_",
                "ANTHROPIC_",
                "OPENAI_"
            ]
            .iter()
            .any(|prefix| upper.starts_with(prefix)),
            "reserved agent environment name"
        );
        let value = value
            .as_str()
            .filter(|v| v.len() <= 16 * 1024 && !v.contains('\0'))
            .context("invalid agent environment value")?;
        result.insert(name.clone(), value.to_owned());
    }
    Ok(result)
}

fn choice(value: Option<&Value>, what: &str, limit: usize) -> Result<Option<String>> {
    value
        .map(|value| {
            let text = value
                .as_str()
                .filter(|text| {
                    !text.is_empty()
                        && text.trim() == *text
                        && text.len() <= limit
                        && !text.chars().any(char::is_control)
                })
                .with_context(|| format!("invalid {what}"))?;
            Ok(text.to_owned())
        })
        .transpose()
}

fn checked_id(value: Option<String>) -> Result<Option<String>> {
    choice(value.map(Value::String).as_ref(), "launch ID", 256)
}

fn child_mode(
    config: &config::Settings,
    context: &pilsner_catalog::DiscoveryContext,
    parent: Option<&Agent>,
    provider: &str,
    mut mode: Option<String>,
    options: &mut provider_options::Options,
    features: &Value,
) -> Result<Option<String>> {
    let configured_mode = |provider: &str| {
        config
            .providers
            .get(provider)
            .and_then(|p| p.default_mode_id.clone())
    };
    let default_mode = configured_mode(provider);

    if let Some(parent) = parent {
        let parent_mode = parent
            .mode_id
            .clone()
            .or_else(|| configured_mode(&parent.provider));
        let planning = parent.provider_options.get("plan_mode") == Some(&Value::Bool(true));
        // Configured modes can carry arbitrary owner-supplied arguments.
        // Without a permission ordering, only inherit a mode on the same profile.
        if parent.provider == provider {
            ensure!(
                mode.as_ref()
                    .is_none_or(|mode| Some(mode) == parent_mode.as_ref()),
                "agent caller cannot change its child to a different mode"
            );
            mode = parent_mode;
            if planning {
                ensure!(
                    !features.get("plan_mode").is_some_and(|v| *v != true),
                    "agent caller cannot leave planning mode through its child"
                );
                options.insert("plan_mode".into(), Value::Bool(true));
            }
        } else {
            ensure!(
                parent_mode.is_none()
                    && !planning
                    && mode.is_none()
                    && default_mode.is_none()
                    && config.catalog.cached_modes(provider, context).is_empty(),
                "child mode permissions could not be verified for a different provider"
            );
        }
    }
    Ok(mode.or(default_mode))
}

impl Host {
    async fn resolve_creation_target(
        &self,
        actor: &Principal,
        agent: Option<String>,
        workspace: Option<String>,
        explicit_workspace: Option<String>,
        cwd: Option<String>,
        explicit_delegation: bool,
    ) -> Result<(Option<Agent>, Option<pilsner_storage::Workspace>, PathBuf)> {
        let (parent, target) = self
            .db
            .call(move |db| {
                let parent = agent.map(|agent| db.agent(&agent)).transpose()?;
                if let Some(parent) = &parent {
                    ensure!(!parent.archived, "launch agent is archived");
                    ensure!(
                        workspace
                            .as_ref()
                            .is_none_or(|id| id == &parent.workspace_id),
                        "launch agent is outside the launch workspace"
                    );
                }
                let scope = workspace
                    .as_ref()
                    .or(parent.as_ref().map(|a| &a.workspace_id));
                ensure!(
                    (explicit_delegation && parent.is_some())
                        || scope
                            .zip(explicit_workspace.as_ref())
                            .is_none_or(|(a, b)| a == b),
                    "target is outside the launch workspace"
                );
                let target = explicit_workspace
                    .as_ref()
                    .or(scope)
                    .map(|id| db.workspace(id))
                    .transpose()?;
                ensure!(
                    target.as_ref().is_none_or(|target| !target.archived),
                    "workspace is archived"
                );
                Ok((parent, target))
            })
            .await?;
        if let Some(parent) = &parent {
            actor.check(
                self.policy.as_ref(),
                "agent.get",
                &json!({
                    "id":parent.id,"agentId":parent.id,"workspaceId":parent.workspace_id,
                }),
            )?;
        }
        let path = match (&target, &cwd) {
            (Some(target), None) => &target.cwd,
            (None, Some(cwd)) => cwd,
            _ => anyhow::bail!("provide a workspace or a working directory, not both"),
        };
        let path = PathBuf::from(path);
        ensure!(
            path.is_absolute() && path.is_dir(),
            "working directory must exist on the host"
        );
        // Existing workspaces are keyed by ID and use their registered runtime
        // path. For a new workspace, authorize the canonical directory.
        let path = if target.is_some() {
            path
        } else {
            path.canonicalize().context("invalid working directory")?
        };
        let workspace = target.as_ref().map(|target| target.id.as_str());
        let position = json!({"workspaceId":workspace,"cwd":path});
        if workspace.is_some() {
            actor.check(self.policy.as_ref(), "workspace.inspect", &position)?;
        }
        Ok((parent, target, path))
    }

    pub(super) async fn run_agent(
        self: &Arc<Self>,
        actor: &Principal,
        request: Value,
        key: String,
        hub_execution: bool,
    ) -> Result<Value> {
        let Request {
            workspace,
            agent,
            cwd,
            delegation_token,
            mut args,
        } = serde_json::from_value(request)?;
        ensure!(
            delegation_token.is_none(),
            "child delegation is only for create_agent"
        );
        ensure!(cwd.is_none(), "unexpected launch directory");
        let fields = args.as_object().context("expected run options")?;
        ensure!(
            fields.keys().all(|key| matches!(
                key.as_str(),
                "provider"
                    | "model"
                    | "modeId"
                    | "thinkingOptionId"
                    | "providerOptions"
                    | "mcpServers"
                    | "triggerMcp"
                    | "workspaceId"
                    | "newWorkspace"
                    | "outputSchema"
                    | "env"
                    | "cwd"
                    | "title"
                    | "prompt"
                    | "images"
                    | "labels"
                    | "background"
            )),
            "unsupported run option"
        );
        if agent.is_some() {
            ensure!(
                matches!(
                    actor.origin,
                    Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
                ),
                "local launch required for agent parentage"
            );
        }
        let text = |name: &str, size| choice(fields.get(name).filter(|v| !v.is_null()), name, size);
        let mut mcp_servers = fields
            .get("mcpServers")
            .filter(|v| !v.is_null())
            .map(dispatch::mcp_servers)
            .transpose()?;
        let provider = text("provider", 256)?.context("missing provider")?;
        let model = text("model", 512)?;
        let mode = text("modeId", 512)?;
        let thinking = text("thinkingOptionId", 512)?;
        let explicit = text("workspaceId", 256)?;
        if let Some(config) = fields.get("triggerMcp") {
            ensure!(
                actor.origin == Origin::Local
                    && agent.is_none()
                    && workspace.is_none()
                    && explicit.is_some()
                    && mcp_servers.is_none()
                    && fields.get("newWorkspace").is_none(),
                "trigger tools require an isolated local connector launch"
            );
            let id = uuid::Uuid::parse_str(&key)
                .map_err(|_| anyhow::anyhow!("invalid trigger execution"))?;
            let url = config["url"]
                .as_str()
                .filter(|url| url.len() <= 2048)
                .and_then(|url| reqwest::Url::parse(url).ok())
                .context("invalid trigger MCP URL")?;
            let token = config["token"]
                .as_str()
                .filter(|token| {
                    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                .context("invalid trigger MCP credential")?;
            ensure!(
                config.as_object().is_some_and(|config| config.len() == 2)
                    && url.path() == format!("/trigger-sessions/{id}/mcp")
                    && url.query().is_none(),
                "invalid trigger MCP scope"
            );
            mcp_servers = Some(dispatch::mcp_servers(&json!({"pilsner_hub_trigger":{
                "type":"http","url":url.as_str(),"headers":{"Authorization":format!("Bearer {token}")},
            }}))?);
        }
        let environment = if let Some(input) = fields.get("env") {
            ensure!(
                agent.is_none()
                    && workspace.is_none()
                    && matches!(
                        actor.origin,
                        Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
                    ),
                "agent environment requires an unbound local launch"
            );
            Some(run_environment(input)?)
        } else {
            None
        };
        let cwd = text("cwd", 8192)?;
        let recipe = fields.get("newWorkspace").cloned();
        if let Some(recipe) = &recipe {
            ensure!(
                agent.is_none() && workspace.is_none() && explicit.is_none() && cwd.is_some(),
                "a new workspace requires an unbound run and source directory"
            );
            ensure!(
                matches!(
                    actor.origin,
                    Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
                ),
                "local workspace session required"
            );
            ensure!(
                recipe
                    .as_object()
                    .is_some_and(|fields| fields.keys().all(|field| matches!(
                        field.as_str(),
                        "isolation"
                            | "mode"
                            | "worktreeSlug"
                            | "branchName"
                            | "baseBranch"
                            | "branch"
                            | "prNumber"
                            | "forge"
                    ))),
                "invalid run workspace recipe"
            );
        }
        text("title", 4096)?;
        ensure!(
            args["background"].is_null() || args["background"].is_boolean(),
            "invalid background flag"
        );
        ensure!(
            args["prompt"]
                .as_str()
                .is_some_and(|prompt| !prompt.trim().is_empty())
                || args["images"]
                    .as_array()
                    .is_some_and(|imgs| !imgs.is_empty()),
            "provide a prompt or an image"
        );
        ensure!(
            pilsner_storage::agent_labels(&args["labels"])?
                .iter()
                .all(|(key, value)| !key.trim().is_empty()
                    && key.len() <= 256
                    && !key.trim().to_ascii_lowercase().starts_with("paseo.")
                    && !key.chars().chain(value.chars()).any(char::is_control)),
            "invalid or reserved agent labels"
        );
        let mut options = provider_options::from_draft(&args)?;
        let (parent, target, path) = self
            .resolve_creation_target(
                actor,
                checked_id(agent)?,
                checked_id(workspace)?,
                explicit,
                cwd,
                false,
            )
            .await?;
        let config = self.config.read().await;
        let mut context = discovery_context(path.clone());
        context.workspace_scoped = target.is_some();
        let mode = child_mode(
            &config,
            &context,
            parent.as_ref(),
            &provider,
            mode,
            &mut options,
            &args["providerOptions"],
        )?;
        let mut launch = config.catalog.launch(
            &provider,
            path.clone(),
            "",
            &pilsner_catalog::LaunchOptions {
                model,
                mode_id: mode.clone(),
                ..Default::default()
            },
        )?;
        launch.select_thinking(thinking)?;
        drop(config);

        let workspace = target.as_ref().map(|w| w.id.as_str());
        args["cwd"] = json!(path);
        args["workspaceId"] = json!(workspace);
        args["providerOptions"] = json!(options);
        if let Some(servers) = mcp_servers {
            args["mcpServers"] = servers;
        }
        if args.get("triggerMcp").is_some()
            && launch.provider == pilsner_providers::Provider::Claude
        {
            // Only the validated local connector path can request this policy.
            // The Hub checks the individual arrival's grants on every tool call.
            let allowed = [
                "reply",
                "finish_execution",
                "slack_list_channels",
                "slack_read",
                "slack_post",
                "discord_list_channels",
                "discord_read",
                "discord_post",
                "discord_latest",
            ];
            args["toolPolicy"] = json!({"preapproved":allowed.map(|tool|
                json!({"kind":"mcp","server":"pilsner_hub_trigger","tool":tool})
            )});
        }
        args.as_object_mut()
            .expect("validated run options")
            .remove("triggerMcp");
        if parent.is_some() {
            args["modeId"] = json!(mode);
        }
        if parent.as_ref().is_some_and(|p| p.background) {
            args["background"] = json!(true);
        }
        // Only trusted placement and effective settings are needed by policy.
        let mut scope = json!({"workspaceId":workspace,"cwd":path,"provider":provider,"model":launch.model,
            "modeId":mode,"thinkingOptionId":launch.thinking_option_id,"providerOptions":options,
            "background":args["background"], "parentId":parent.as_ref().map(|p|&p.id)});
        if let Some(values) = &environment {
            scope["environmentKeys"] = json!(values.keys().collect::<Vec<_>>());
        }
        actor.check(self.policy.as_ref(), "agent.create", &scope)?;
        if workspace.is_none() {
            actor.check(self.policy.as_ref(), "workspace.create", &scope)?;
        }
        let path = if let Some(mut recipe) = recipe {
            let binding = key.clone();
            let (original, (reservation, existing)) = self
                .db
                .call(move |db| {
                    let receipt = db.reserve_run_workspace(&binding, &args)?;
                    Ok((args, receipt))
                })
                .await?;
            args = original;
            args.as_object_mut().unwrap().remove("newWorkspace");
            let id = if let Some(id) = existing {
                id
            } else {
                recipe["path"] = json!(path);
                recipe["background"] = args["background"].clone();
                let created = Box::pin(self.workspace_action(
                    actor,
                    "mcp.workspace.create",
                    json!({"args":recipe}),
                    reservation,
                ))
                .await?;
                dispatch::string(&created, "workspaceId")?
            };
            let (_, _, directory) = self
                .resolve_creation_target(actor, None, None, Some(id.clone()), None, false)
                .await?;
            scope["workspaceId"] = json!(id);
            scope["cwd"] = json!(directory);
            actor.check(self.policy.as_ref(), "agent.create", &scope)?;
            args["workspaceId"] = json!(id);
            args["cwd"] = json!(directory);
            directory
        } else {
            path
        };
        args.as_object_mut().unwrap().remove("env");
        let attribution = Some(Attribution {
            parent_id: parent.map(|p| p.id),
            notify: None,
            environment,
            registration: None,
            hub_execution,
            delegation: None,
        });
        let agent =
            Box::pin(self.create_agent_with_attribution(actor, args, key, attribution)).await?;
        Ok(json!({"agent":agent,"cwd":path}))
    }

    pub(super) async fn mcp_create(
        self: &Arc<Self>,
        actor: &Principal,
        request: Value,
        key: String,
    ) -> Result<Value> {
        ensure!(
            matches!(
                actor.origin,
                Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
            ),
            "local agent creation tool session required"
        );
        let Request {
            workspace,
            agent,
            cwd,
            delegation_token,
            args,
        } = serde_json::from_value(request)?;
        let fields = args
            .as_object()
            .context("expected create_agent arguments")?;
        ensure!(
            fields.keys().all(|field| matches!(
                field.as_str(),
                "title"
                    | "provider"
                    | "initialPrompt"
                    | "workspaceId"
                    | "settings"
                    | "labels"
                    | "background"
                    | "notifyOnFinish"
            )),
            "unknown create_agent argument"
        );
        let title = pilsner_storage::normalized_title(&args["title"])?
            .filter(|title| title.encode_utf16().count() <= 60)
            .context("provide a title of at most 60 characters")?;
        let prompt = args["initialPrompt"]
            .as_str()
            .filter(|text| text.len() <= 32 * 1024 && !text.contains('\0'))
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .context("provide a nonempty initial prompt of at most 32 KiB")?;
        let (provider, model) = args["provider"]
            .as_str()
            .and_then(|pair| pair.trim().split_once('/'))
            .context("provide a provider/model pair")?;
        let provider = choice(Some(&json!(provider.trim())), "provider", 512)?
            .context("provide a provider")?;
        let model = choice(Some(&json!(model.trim())), "model", 512)?;
        let explicit_workspace = choice(args.get("workspaceId"), "workspaceId", 256)?;
        let workspace = checked_id(workspace)?;
        let agent = checked_id(agent)?;
        let background = args
            .get("background")
            .map(|v| v.as_bool().context("invalid background flag"))
            .transpose()?;
        let notifying = args
            .get("notifyOnFinish")
            .map(|v| v.as_bool().context("invalid notifyOnFinish flag"))
            .transpose()?
            .unwrap_or(agent.is_some());
        ensure!(
            !notifying || agent.is_some(),
            "completion notifications require a launch agent"
        );
        let labels = if let Some(value) = args.get("labels") {
            let keys = value.as_object().context("labels must be an object")?;
            ensure!(
                keys.keys()
                    .all(|key| !key.trim().to_ascii_lowercase().starts_with("paseo.")),
                "reserved agent labels cannot be set"
            );
            pilsner_storage::agent_labels(value)?
        } else {
            Default::default()
        };
        let mut mode = None;
        let mut thinking = None;
        let mut instructions = None;
        let mcp_servers = args
            .get("mcpServers")
            .filter(|v| !v.is_null())
            .map(dispatch::mcp_servers)
            .transpose()?;
        let mut options = Default::default();
        if let Some(settings) = args.get("settings") {
            let settings = settings
                .as_object()
                .context("expected create_agent settings")?;
            for (field, value) in settings {
                match field.as_str() {
                    "modeId" => mode = choice(Some(value), "modeId", 512)?,
                    "thinkingOptionId" => {
                        thinking = choice(Some(value), "thinkingOptionId", 512)?;
                    }
                    "features" => provider_options::apply(&mut options, value)?,
                    "systemPrompt" => instructions = Some(dispatch::system_prompt(value)?),
                    _ => anyhow::bail!("unknown create_agent setting"),
                }
            }
        }
        let token = delegation_token.map(zeroize::Zeroizing::new);
        let (parent, target, path) = self
            .resolve_creation_target(
                actor,
                agent,
                workspace,
                explicit_workspace,
                cwd,
                token.is_some(),
            )
            .await?;
        let delegation = match (&parent, &target) {
            (Some(parent), Some(target)) if parent.workspace_id != target.id => Some(
                self.delegation_grant(actor, parent, target, token.as_deref().map(String::as_str))?,
            ),
            _ => None,
        };
        let workspace = target.as_ref().map(|target| target.id.as_str());
        let config = self.config.read().await;
        let catalog = config.catalog.clone();
        if instructions.is_some() {
            ensure!(
                catalog.enabled_adapter(&provider) == Some(pilsner_catalog::Adapter::Codex),
                "system prompts are supported only by Codex"
            );
        }
        let mut context = discovery_context(path.clone());
        context.workspace_scoped = target.is_some();
        let mode = child_mode(
            &config,
            &context,
            parent.as_ref(),
            &provider,
            mode,
            &mut options,
            &args["settings"]["features"],
        )?;
        let launch = catalog.launch(
            &provider,
            path.clone(),
            "",
            &pilsner_catalog::LaunchOptions {
                model,
                mode_id: mode.clone(),
                ..Default::default()
            },
        )?;
        let mut launch = launch;
        launch.select_thinking(thinking.clone())?;
        drop(config);

        let background =
            background.unwrap_or_else(|| parent.as_ref().is_some_and(|a| a.background));
        let mut request = json!({
            "provider":provider,"model":launch.model,"modeId":mode,
            "thinkingOptionId":thinking,"providerOptions":options,"title":title,
            "workspaceId":workspace,"cwd":path,"background":background,
            "labels":labels,"prompt":prompt
        });
        if let Some(servers) = mcp_servers {
            request["mcpServers"] = servers;
        }
        if let Some(text) = instructions {
            request["systemPrompt"] = json!(text);
        }
        let mut scope = request.clone();
        if let Some(parent) = &parent {
            scope["parentId"] = json!(parent.id);
        }
        actor.check(self.policy.as_ref(), "agent.create", &scope)?;
        if workspace.is_none() {
            actor.check(self.policy.as_ref(), "workspace.create", &request)?;
        }
        // Validate the executable without probing it or exposing catalog errors.
        // An accepted receipt can still replay when the executable has gone away.
        let receipt = key.clone();
        if !self
            .db
            .call(move |db| db.has_agent_receipt(&receipt))
            .await?
        {
            let snapshot = catalog.snapshot(&context, "mcp-agent-create");
            ensure!(
                snapshot.entries.iter().any(|entry| {
                    entry.provider == provider
                        && entry.status != pilsner_catalog::Status::Unavailable
                }),
                "provider executable unavailable"
            );
        }
        let attribution = parent.map(|parent| Attribution::child(parent, notifying, delegation));
        let agent =
            Box::pin(self.create_agent_with_attribution(actor, request, key, attribution)).await?;
        let guidance = if agent["completionRegistered"] == true {
            agent_completion::GUIDANCE
        } else {
            "Creation acknowledged. Observe completion using get_agent_status or get_agent_activity."
        };
        let id = dispatch::string(&agent, "id")?;
        let snapshot = wire::automation_agent_snapshot(self, id).await?;
        Ok(json!({
            "agentId":snapshot["id"],"type":snapshot["provider"],"status":snapshot["status"],
            "cwd":snapshot["cwd"],"workspaceId":snapshot["workspaceId"],
            "parentAgentId":snapshot["parentAgentId"],
            "currentModeId":snapshot["currentModeId"],"availableModes":snapshot["availableModes"],
            "guidance":guidance
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::AccessPolicy;
    use crate::daemon_fixture::DaemonFixture;
    use pilsner_client::{Auth, Client};

    struct DenyEffective;

    impl AccessPolicy for DenyEffective {
        fn authorize(&self, _: Origin, _: Option<&str>, method: &str, args: &Value) -> Result<()> {
            ensure!(
                !matches!(method, "mcp.agent.create" | "agent.run"),
                "unresolved creation alias reached policy"
            );
            if method == "agent.create" {
                if args.get("environmentKeys").is_some() {
                    ensure!(
                        args["environmentKeys"] == json!(["ATLAS_REGION"])
                            && !args.to_string().contains("fixture-setting"),
                        "environment policy payload must contain names only"
                    );
                    anyhow::bail!("environment denied");
                }
                ensure!(
                    args["provider"] == "synthetic"
                        && args["model"] == "vendor/real"
                        && args["cwd"].is_string()
                        && args["background"] == true,
                    "policy did not receive the effective creation request"
                );
                anyhow::bail!("effective model denied");
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn create_checks_the_effective_model_and_rejects_remote_callers() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        crate::init_home(&home)?;
        let password = "synthetic-loopback-password";
        let password_file = temp.path().join("password");
        fs::write(&password_file, password)?;
        fs::write(
            home.join("config.json"),
            json!({
                "listen":"127.0.0.1:0",
                "passwordFile":password_file,
                "providers":{"synthetic":{
                    "adapter":"codex","command":temp.path().join("missing-synthetic-executable"),
                    "models":[{"id":"vendor/real","aliases":["friendly"]}]
                }}
            })
            .to_string(),
        )?;
        let daemon = DaemonFixture::start(
            &home,
            crate::serve_with_policy(home.clone(), None, None, Arc::new(DenyEffective)),
        )
        .await?;
        let endpoint = &daemon.endpoint;
        let url = format!("ws://{}/ws", endpoint.listen);
        let token = fs::read_to_string(home.join("runtime/local-credential"))?;
        let mut owner = Client::connect(&url, Auth::Local(token)).await?;
        let request = json!({"cwd":temp.path(),"args":{
            "title":"Policy fixture","initialPrompt":"Never run",
            "provider":"synthetic/friendly","background":true
        }});
        // Stdin RPC deliberately suppresses host diagnostics. Check the
        // actual adapter rejection here at the authenticated wire boundary.
        let mut unsupported = request.clone();
        unsupported["args"]["provider"] = json!("pi/fixture");
        unsupported["args"]["settings"] = json!({"systemPrompt":"private fixture"});
        let rejection = owner
            .request("mcp.agent.create", unsupported)
            .await
            .unwrap_err();
        assert!(
            rejection
                .to_string()
                .contains("system prompts are supported only by Codex")
        );
        assert!(!rejection.to_string().contains("private fixture"));
        let rejected = owner
            .request("mcp.agent.create", request.clone())
            .await
            .unwrap_err();
        assert!(
            rejected.to_string().contains("effective model denied"),
            "{rejected}"
        );
        let run = json!({"args":{
            "cwd":temp.path(), "provider":"synthetic", "model":"friendly",
            "prompt":"Never run", "background":true
        }});
        let denied = owner.request("agent.run", run.clone()).await.unwrap_err();
        assert!(
            denied.to_string().contains("effective model denied"),
            "{denied}"
        );
        let mut with_env = run.clone();
        with_env["args"]["env"] = json!({"ATLAS_REGION":"fixture-setting"});
        let denied = owner
            .request("agent.run", with_env.clone())
            .await
            .unwrap_err();
        assert!(
            denied.to_string().contains("environment denied"),
            "{denied}"
        );
        assert_eq!(owner.request("workspace.list", json!({})).await?, json!([]));
        assert_eq!(owner.request("agent.list", json!({})).await?, json!([]));

        let mut remote = Client::connect(&url, Auth::Password(password.to_owned())).await?;
        let denied = remote.request("agent.run", with_env).await.unwrap_err();
        assert!(
            denied.to_string().contains("unbound local launch"),
            "{denied}"
        );
        assert!(!denied.to_string().contains("fixture-setting"));
        let mut attributed = run;
        attributed["agent"] = json!("someone-else");
        let denied = remote.request("agent.run", attributed).await.unwrap_err();
        assert!(
            denied.to_string().contains("local launch required"),
            "{denied}"
        );
        let rejected = remote
            .request("mcp.agent.create", request)
            .await
            .unwrap_err();
        assert!(
            rejected
                .to_string()
                .contains("local agent creation tool session required"),
            "{rejected}"
        );
        remote.close().await?;
        daemon.stop(&mut owner).await
    }
}
