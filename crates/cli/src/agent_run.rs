use crate::{
    Cli, CodexOptions,
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
    prompt_input::PromptInput,
};
use anyhow::{Context, Result, anyhow, ensure};
use pilsner_client::{Client, FinishStatus};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(clap::Args)]
pub(super) struct Run {
    /// Agent provider, optionally with a model (e.g. codex/gpt-5.4).
    #[arg(long, default_value = "codex")]
    provider: String,
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    mode: Option<String>,
    #[arg(long, alias = "thinking-option-id")]
    thinking: Option<String>,
    #[command(flatten)]
    options: CodexOptions,
    #[arg(long, conflicts_with = "workspace")]
    cwd: Option<PathBuf>,
    /// Run in the selected workspace.
    #[arg(long)]
    workspace: Option<String>,
    #[command(flatten)]
    placement: Placement,
    /// Assign a title to the agent.
    #[arg(long, alias = "name")]
    title: Option<String>,
    /// Add a label as KEY=VALUE. May be repeated.
    #[arg(long = "label", value_name = "KEY=VALUE")]
    labels: Vec<String>,
    /// Set a project variable for this agent and provider only. Repeat for additional values.
    #[arg(long = "env", value_name = "KEY=VALUE")]
    environment: Vec<String>,
    /// Return immediately without waiting for completion.
    #[arg(long, short = 'd', aliases = ["detach", "background"])]
    no_wait: bool,
    /// Create a hidden agent and return immediately.
    #[arg(long)]
    hidden: bool,
    /// Maximum time to wait, e.g. 30s or 5m. Does not cancel the agent.
    #[arg(long, value_parser = crate::wait::parse_duration)]
    wait_timeout: Option<Duration>,
    /// Validate the final JSON response against an inline schema or local JSON file.
    #[arg(long)]
    output_schema: Option<String>,
    #[arg(long, hide = true, requires_all = ["no_wait", "workspace"], conflicts_with_all = ["hidden", "output_schema"])]
    hub_output_schema_json: Option<String>,
    #[arg(long, hide = true, requires_all = ["no_wait", "workspace"], conflicts_with = "hidden")]
    hub_trigger_mcp: bool,
    #[arg(long, hide = true, requires_all = ["no_wait", "workspace"], conflicts_with = "hidden")]
    hub_native_approval_json: Option<String>,
    #[command(flatten)]
    input: PromptInput,
}

#[derive(clap::Args)]
struct Placement {
    /// Create a separate workspace, optionally in an isolated Git checkout.
    #[arg(long, value_parser = ["local", "worktree"], conflicts_with_all = ["workspace", "worktree"])]
    new_workspace: Option<String>,
    #[arg(long, hide = true, conflicts_with_all = ["workspace", "worktree_slug"])]
    worktree: Option<String>,
    #[arg(long, value_enum)]
    worktree_mode: Option<crate::worktree::Mode>,
    #[arg(long)]
    worktree_slug: Option<String>,
    #[arg(long)]
    new_branch: Option<String>,
    /// Bare names prefer the cached origin branch. Use refs/heads/ for local commits.
    #[arg(long)]
    base: Option<String>,
    #[arg(long)]
    branch: Option<String>,
    #[arg(long, value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
    pr_number: Option<u64>,
    #[arg(long, value_parser = ["github", "gitlab", "gitea", "forgejo", "codeberg"])]
    forge: Option<String>,
}

impl Placement {
    fn resolve(self, info: &Value, bound: bool) -> Result<Option<Value>> {
        let isolation = self
            .new_workspace
            .as_deref()
            .or(self.worktree.as_ref().map(|_| "worktree"));
        ensure!(
            isolation == Some("worktree")
                || (self.worktree_mode.is_none()
                    && self.worktree_slug.is_none()
                    && self.new_branch.is_none()
                    && self.branch.is_none()
                    && self.base.is_none()
                    && self.pr_number.is_none()
                    && self.forge.is_none()),
            "checkout options require --new-workspace worktree"
        );
        let Some(isolation) = isolation else {
            return Ok(None);
        };
        ensure!(!bound, "cannot replace the launch workspace");
        ensure!(
            info["features"]["pilsnerRunWorkspace"] == true
                && info["features"]["pilsnerScopedAgentRun"] == true,
            "update the host to run in a new workspace"
        );
        Ok(Some(json!({
            "isolation":isolation, "mode":self.worktree_mode, "worktreeSlug":self.worktree_slug.or(self.worktree),
            "branchName":self.new_branch, "baseBranch":self.base, "branch":self.branch,
            "prNumber":self.pr_number, "forge":self.forge
        })))
    }
}

#[derive(Debug)]
struct RunError(&'static str, String);

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for RunError {}

fn failure(code: &'static str, message: impl Into<String>) -> anyhow::Error {
    RunError(code, message.into()).into()
}

impl Run {
    pub(super) async fn execute(self, client: &mut Client, home: &Path, cli: &Cli) -> Result<()> {
        self.run(client, home, cli).await.map_err(|error| {
            let output = cli.output();
            if cli.output_format.is_none() || matches!(output, Output::Table) {
                error
            } else {
                let code = error
                    .downcast_ref::<RunError>()
                    .map_or("AGENT_CREATE_FAILED", |error| error.0);
                RenderedError(structured(
                    output,
                    &json!({"error":{"code":code,"message":error.to_string()}}),
                ))
                .into()
            }
        })
    }

    async fn run(self, client: &mut Client, home: &Path, cli: &Cli) -> Result<()> {
        let raw = cli.json && cli.output_format.is_none() && !cli.quiet;
        let wait = !self.no_wait && !self.hidden;
        let stream = wait && !raw && !cli.quiet && cli.output_format.is_none();
        let scope = Scope::from_env()?;
        scope.verify_host(&client.info, cli.host.is_some())?;
        let schema = if let Some(input) = self.output_schema {
            if !wait || cli.quiet {
                return Err(failure(
                    "INVALID_OPTIONS",
                    "--output-schema requires a foreground run with output",
                ));
            }
            ensure!(
                client.info["features"]["pilsnerTurnOutputSchema"] == true
                    && client.info["features"]["pilsnerScopedAgentRun"] == true
                    && client.info["features"]["pilsnerScopedAgentSend"] == true,
                "update the host to run with an output schema"
            );
            Some(
                crate::run_schema::Contract::compile(&input)
                    .map_err(|e| failure("INVALID_OUTPUT_SCHEMA", e.to_string()))?,
            )
        } else {
            None
        };
        let hub_schema = if let Some(input) = self.hub_output_schema_json.as_deref() {
            ensure!(
                raw && cli.host.is_none()
                    && !scope.is_bound()
                    && cli
                        .key
                        .as_deref()
                        .is_some_and(|key| uuid::Uuid::parse_str(key).is_ok()),
                "Hub output schemas require a keyed local connector run"
            );
            ensure!(
                client.info["features"]["pilsnerTurnOutputSchema"] == true
                    && client.info["features"]["pilsnerScopedAgentRun"] == true,
                "update the host to run with an output schema"
            );
            Some(hub_inline_schema(input)?)
        } else {
            None
        };
        let trigger_mcp = if self.hub_trigger_mcp {
            ensure!(
                raw && cli.host.is_none()
                    && !scope.is_bound()
                    && cli
                        .key
                        .as_deref()
                        .is_some_and(|key| uuid::Uuid::parse_str(key).is_ok())
                    && client.info["features"]["pilsnerHubTriggerMcp"] == true,
                "Hub trigger tools require a keyed local connector run on an updated host"
            );
            let launch = std::env::var("PILSNER_INTERNAL_HUB_TRIGGER_MCP")
                .ok()
                .filter(|value| value.len() <= 4096)
                .context("missing trigger tool configuration")?;
            Some(
                serde_json::from_str::<Value>(&launch)
                    .map_err(|_| anyhow!("invalid trigger tool configuration"))?,
            )
        } else {
            None
        };
        ensure!(
            self.cwd.is_none() || (!scope.is_bound() && self.workspace.is_none()),
            "--cwd cannot be combined with --workspace or a launch workspace"
        );
        let scoped = client.info["features"]["pilsnerScopedAgentRun"] == true;
        ensure!(
            scoped || !scope.is_bound(),
            "Update the host to run agents from a launch workspace"
        );
        let workspace = checked_option(&self.workspace, 256, "invalid --workspace")?;
        let placement = self.placement.resolve(&client.info, scope.is_bound())?;
        let thinking = checked_option(&self.thinking, 512, "--thinking cannot be empty")?;
        let mode = checked_option(&self.mode, 512, "--mode must contain text")?;
        let title = checked_option(&self.title, 4096, "--title must contain text")?;
        let (provider, model) = resolve_model(&self.provider, self.model.as_deref())?;
        let labels = parse_labels(&self.labels)?;
        let mut environment = BTreeMap::new();
        if !self.environment.is_empty() {
            ensure!(
                scoped && client.info["features"]["pilsnerRunEnvironment"] == true,
                "update the host to set agent environment variables"
            );
            ensure!(
                !scope.is_bound(),
                "cannot override the environment from a launch workspace"
            );
            for flag in &self.environment {
                let (name, value) = flag
                    .split_once('=')
                    .filter(|(name, _)| !name.is_empty())
                    .ok_or_else(|| {
                        failure("INVALID_ENV", "Use --env KEY=VALUE with a nonempty key.")
                    })?;
                environment.insert(name, value);
            }
        }
        let cwd = if workspace.is_none() && !scope.is_bound() {
            Some(crate::path_arg(self.cwd, cli.host.is_some())?)
        } else {
            None
        };
        let (prompt, images) = self.input.resolve()?;
        let key = cli
            .key
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let legacy_workspace_cwd = if !scoped && !stream && !raw && !cli.quiet {
            if let Some(workspace) = workspace {
                let info = client
                    .request_keyed("workspace.get", json!({"id":workspace}), &key)
                    .await
                    .map_err(|_| {
                        failure(
                            "WORKSPACE_NOT_FOUND",
                            "Could not read the selected workspace.",
                        )
                    })?;
                Some(receipt_cwd(&info["cwd"])?.to_owned())
            } else {
                None
            }
        } else {
            None
        };

        let mut options = self.options.patch();
        if let Some(approval) = self.hub_native_approval_json.as_ref() {
            ensure!(
                raw && cli.host.is_none()
                    && !scope.is_bound()
                    && cli
                        .key
                        .as_deref()
                        .is_some_and(|key| uuid::Uuid::parse_str(key).is_ok())
                    && approval.len() <= 16 * 1024,
                "native approval settings require a keyed local connector run"
            );
            let approval: serde_json::Map<String, Value> = serde_json::from_str(approval)
                .map_err(|_| anyhow!("invalid native approval settings"))?;
            ensure!(
                approval.keys().all(|key| options.get(key).is_none()),
                "duplicate provider setting"
            );
            options
                .as_object_mut()
                .expect("options object")
                .extend(approval);
        }
        let mut args = json!({
            "provider":provider,"model":model,"modeId":mode,"thinkingOptionId":thinking,
            "prompt":prompt,"images":images,"workspaceId":workspace,"title":title,
            "background":self.hidden,"providerOptions":options,
        });
        if !labels.is_empty() {
            args["labels"] = json!(labels);
        }
        if !environment.is_empty() {
            args["env"] = json!(environment);
        }
        if let Some(placement) = placement {
            args["newWorkspace"] = placement;
        }
        if let Some(contract) = &schema {
            args["outputSchema"] = contract.schema.clone();
        } else if let Some(schema) = hub_schema {
            args["outputSchema"] = schema;
        }
        if let Some(trigger_mcp) = trigger_mcp {
            args["triggerMcp"] = trigger_mcp;
        }
        if let Some(cwd) = &cwd {
            args["cwd"] = json!(cwd);
        } else if !scoped {
            // Keep the legacy create body stable for existing delivery keys.
            args["cwd"] = Value::Null;
        }
        let result = if scoped {
            client
                .request_keyed("agent.run", scope.request(args), &key)
                .await
        } else {
            client.request_keyed("agent.create", args, &key).await
        }
        .map_err(|_| {
            failure(
                "AGENT_CREATE_FAILED",
                "The host did not confirm agent creation. Inspect the host before retrying.",
            )
        })?;
        let (agent, resolved_cwd) = if scoped {
            (&result["agent"], Some(receipt_cwd(&result["cwd"])?))
        } else {
            (&result, legacy_workspace_cwd.as_deref().or(cwd.as_deref()))
        };
        let id = agent["id"]
            .as_str()
            .filter(|id| valid_id(id, 256))
            .context("invalid created agent ID")?;
        if let Some(contract) = schema {
            let value = contract
                .finish(client, &scope, id, self.wait_timeout)
                .await
                .map_err(|e| failure("OUTPUT_SCHEMA_FAILED", e.to_string()))?;
            let format = match cli.output() {
                Output::Table => Output::Json,
                output => output,
            };
            println!("{}", structured(format, &value));
            return Ok(());
        }
        if stream {
            eprintln!("agent: {id}");
            let follow = crate::stream::follow(client, home, cli.host.as_deref(), id, false);
            if let Some(duration) = self.wait_timeout {
                match tokio::time::timeout(duration, follow).await {
                    Ok(result) => result?,
                    Err(_) => {
                        println!();
                        eprintln!(
                            "Agent did not finish before the wait timeout. Use pilsner wait {id} to keep waiting."
                        );
                    }
                }
            } else {
                follow.await?;
            }
            return Ok(());
        }

        if raw {
            if wait {
                let state = crate::wait::settle(client, id, self.wait_timeout)
                    .await
                    .map_err(|_| {
                        failure(
                            "WAIT_FAILED",
                            format!("Could not confirm agent {id} finished; inspect its status."),
                        )
                    })?;
                ensure!(
                    state["status"] != "error",
                    "agent {id} failed; inspect its logs"
                );
                crate::print_result(&state, true);
            } else {
                crate::print_result(agent, true);
            }
            return Ok(());
        }

        let (status, final_agent) = if wait {
            let reply = client
                .wait_for_finish(id, self.wait_timeout)
                .await
                .map_err(|_| {
                    failure(
                        "WAIT_FAILED",
                        format!("Could not confirm agent {id} finished; inspect its status."),
                    )
                })?;
            let status = match reply.status {
                FinishStatus::Idle => "completed",
                FinishStatus::Timeout => "timeout",
                FinishStatus::Permission => "permission",
                FinishStatus::Error => "error",
            };
            let snapshot = reply.final_agent.filter(|snapshot| snapshot["id"] == id);
            (status, snapshot)
        } else {
            (
                if agent["status"] == "running" {
                    "running"
                } else {
                    "created"
                },
                None,
            )
        };
        if cli.quiet {
            println!("{id}");
            return Ok(());
        }

        let provider = final_agent
            .as_ref()
            .and_then(|snapshot| snapshot["provider"].as_str())
            .or_else(|| agent["provider"].as_str())
            .unwrap_or(provider);
        let title = final_agent
            .as_ref()
            .and_then(|snapshot| snapshot.get("title"))
            .or_else(|| agent.get("title"))
            .and_then(Value::as_str);
        let cwd = resolved_cwd.context("host did not return the run directory")?;
        if matches!(cli.output(), Output::Table) {
            println!(
                "{:<37}  {:<10}  {:<10}  {:<30}  TITLE",
                "AGENT ID", "STATUS", "PROVIDER", "CWD"
            );
            println!(
                "{id:<37}  {status:<10}  {:<10}  {:<30}  {}",
                table_text(provider),
                table_text(cwd),
                table_text(title.unwrap_or("-"))
            );
        } else {
            println!(
                "{}",
                structured(
                    cli.output(),
                    &json!({
                        "agentId":id,"status":status,"provider":provider,"cwd":cwd,"title":title,
                    })
                )
            );
        }
        Ok(())
    }
}

fn hub_inline_schema(input: &str) -> Result<Value> {
    ensure!(input.len() <= 64 * 1024, "Hub output schema exceeds 64 KiB");
    let schema: Value = serde_json::from_str(input)
        .map_err(|_| anyhow!("Hub output schema must be an inline JSON object"))?;
    ensure!(
        schema.is_object(),
        "Hub output schema must be an inline JSON object"
    );
    Ok(schema)
}

fn checked_option<'a>(
    input: &'a Option<String>,
    max: usize,
    error: &'static str,
) -> Result<Option<&'a str>> {
    input
        .as_deref()
        .map(|value| {
            let value = value.trim();
            ensure!(valid_id(value, max), "{error}");
            Ok(value)
        })
        .transpose()
}

fn resolve_model<'a>(
    provider: &'a str,
    model: Option<&'a str>,
) -> Result<(&'a str, Option<&'a str>), RunError> {
    let (provider, embedded) = provider
        .trim()
        .split_once('/')
        .map_or((provider.trim(), None), |(provider, model)| {
            (provider.trim(), Some(model.trim()))
        });
    if !valid_id(provider, 256) || embedded.is_some_and(|model| !valid_id(model, 512)) {
        return Err(RunError(
            "INVALID_PROVIDER",
            "Use --provider PROVIDER or --provider PROVIDER/MODEL.".into(),
        ));
    }
    let model = model.map(str::trim);
    if model.is_some_and(|model| !valid_id(model, 512)) {
        return Err(RunError(
            "INVALID_MODEL",
            "--model must contain text.".into(),
        ));
    }
    if let (Some(embedded), Some(model)) = (embedded, model)
        && embedded != model
    {
        return Err(RunError(
            "CONFLICTING_MODEL_OPTIONS",
            "--provider and --model specify different models.".into(),
        ));
    }
    Ok((provider, model.or(embedded)))
}

fn parse_labels(flags: &[String]) -> Result<BTreeMap<&str, &str>> {
    let invalid = || {
        failure(
            "INVALID_LABEL",
            "Use --label KEY=VALUE with a nonempty key.",
        )
    };
    let mut labels = BTreeMap::new();
    for flag in flags {
        let (key, value) = flag.split_once('=').ok_or_else(invalid)?;
        let key = key.trim();
        if !valid_id(key, 256) || value.chars().any(char::is_control) {
            return Err(invalid());
        }
        if key.to_ascii_lowercase().starts_with("paseo.") {
            return Err(failure(
                "INVALID_LABEL",
                "Reserved agent labels cannot be set.",
            ));
        }
        labels.insert(key, value);
    }
    if serde_json::to_vec(&labels)?.len() > 64 * 1024 {
        return Err(failure("INVALID_LABEL", "Labels exceed 64 KiB."));
    }
    Ok(labels)
}

fn receipt_cwd(value: &Value) -> Result<&str> {
    let path = value
        .as_str()
        .context("host did not return the run directory")?;
    let absolute = Path::new(path).is_absolute()
        || matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
        || path.starts_with(r"\\");
    if !absolute || path.contains('\0') {
        return Err(anyhow!("host returned an invalid run directory"));
    }
    Ok(path)
}

fn table_text(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_shorthand_and_explicit_options_must_agree() {
        assert_eq!(resolve_model("codex", None).unwrap(), ("codex", None));
        assert_eq!(
            resolve_model("codex/model", Some("model")).unwrap(),
            ("codex", Some("model"))
        );
        assert_eq!(
            resolve_model("codex/model", Some("other")).unwrap_err().0,
            "CONFLICTING_MODEL_OPTIONS"
        );
        assert!(resolve_model("codex/", None).is_err());
    }

    #[test]
    fn connector_schema_accepts_bounded_inline_objects_without_loading_paths() -> Result<()> {
        let schema = json!({"type":"object","additionalProperties":false});
        assert_eq!(hub_inline_schema(&schema.to_string())?, schema);
        let path = tempfile::NamedTempFile::new()?;
        std::fs::write(path.path(), schema.to_string())?;
        let error = hub_inline_schema(path.path().to_str().unwrap()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Hub output schema must be an inline JSON object"
        );
        assert!(hub_inline_schema("[]").is_err());
        assert!(hub_inline_schema(&format!("{{{{{}}}}}", " ".repeat(64 * 1024))).is_err());
        Ok(())
    }

    #[test]
    fn label_values_can_contain_equals_but_cannot_set_parentage() {
        let flags = ["stage=test=blue".into()];
        assert_eq!(parse_labels(&flags).unwrap()["stage"], "test=blue");
        assert!(parse_labels(&["PASEO.parent-agent-id=example".into()]).is_err());
        assert!(parse_labels(&["=missing key".into()]).is_err());
    }
}
