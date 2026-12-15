//! Resolve local launch context before using the durable agent creation path.
use super::{access::Origin, access::Principal, *};
use crate::dispatch::discovery_context;
use pilsner_storage::Agent;

pub(super) fn handles(action: &str) -> bool {
    action == "mcp.agent.create"
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    workspace: Option<String>,
    agent: Option<String>,
    cwd: Option<String>,
    args: Value,
}

/// Constructed only after resolving and authorizing a local MCP caller.
pub(super) struct Attribution {
    parent: Agent,
    notifying: bool,
}

impl Attribution {
    pub(super) fn into_parts(self) -> (Option<String>, Option<agent_completion::Request>) {
        let notify = self
            .notifying
            .then(|| agent_completion::Request::from_agent(&self.parent));
        (Some(self.parent.id), notify)
    }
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

impl Host {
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
                    scope
                        .zip(explicit_workspace.as_ref())
                        .is_none_or(|(a, b)| a == b),
                    "target is outside the launch workspace"
                );
                let target = scope
                    .or(explicit_workspace.as_ref())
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
            _ => anyhow::bail!("invalid create_agent placement"),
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
            path.canonicalize()
                .context("invalid MCP working directory")?
        };
        let workspace = target.as_ref().map(|target| target.id.as_str());
        let position = json!({"workspaceId":workspace,"cwd":path});
        if workspace.is_some() {
            actor.check(self.policy.as_ref(), "workspace.inspect", &position)?;
        }
        let config = self.config.read().await;
        let catalog = config.catalog.clone();
        if instructions.is_some() {
            ensure!(
                catalog.enabled_adapter(&provider) == Some(pilsner_catalog::Adapter::Codex),
                "system prompts are supported only by Codex"
            );
        }
        let configured_mode = |provider: &str| {
            config
                .providers
                .get(provider)
                .and_then(|p| p.default_mode_id.clone())
        };
        let default_mode = configured_mode(&provider);
        let context = discovery_context(path.clone());
        if let Some(parent) = &parent {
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
                        !args["settings"]["features"]
                            .get("plan_mode")
                            .is_some_and(|v| *v != true),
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
                        && catalog.cached_modes(&provider, &context).is_empty(),
                    "child mode permissions could not be verified for a different provider"
                );
            }
        }
        mode = mode.or(default_mode);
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
        let attribution = parent.map(|parent| Attribution { parent, notifying });
        let agent = Box::pin(self.dispatch_with_attribution(
            actor,
            "agent.create",
            request,
            key,
            attribution,
        ))
        .await?;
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
            ensure!(method != "mcp.agent.create", "MCP alias reached policy");
            if method == "agent.create" {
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
        assert_eq!(owner.request("workspace.list", json!({})).await?, json!([]));
        assert_eq!(owner.request("agent.list", json!({})).await?, json!([]));

        let mut remote = Client::connect(&url, Auth::Password(password.to_owned())).await?;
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
