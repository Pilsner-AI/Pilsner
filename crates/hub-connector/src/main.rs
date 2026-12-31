use anyhow::{Context, Result, ensure};
use clap::Parser;
use pilsner_hub_connector::{Registration, load, setting_id};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    net::IpAddr,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

mod attachments;
mod execution_mcp;
mod experiment_schedule;
mod launch_catalog;
mod launch_contract;
mod native_approval;

#[derive(Parser)]
#[command(
    name = "pilsner-hub-connector",
    version,
    about = "Dispatch Hub jobs to a local Pilsner daemon"
)]
struct Options {
    #[arg(long, env = "PILSNER_HUB_URL")]
    hub: Option<String>,
    #[arg(long, env = "PILSNER_HUB_WORKER_ID")]
    worker: Option<String>,
    /// Use the worker registration saved in the selected Pilsner home.
    #[arg(long)]
    saved: bool,
    #[arg(long, env = "PILSNER_HOME")]
    pilsner_home: PathBuf,
    #[arg(long)]
    state: PathBuf,
    #[arg(long, default_value = "pilsner")]
    pilsner: OsString,
    #[arg(long = "allow-workspace")]
    allow_workspaces: Vec<String>,
    /// Admit only these local bounded experiment schedules from the saved Hub.
    #[arg(
        long = "allow-experiment-schedule",
        value_name = "SCHEDULE_ID",
        requires = "saved"
    )]
    allow_experiment_schedules: Vec<String>,
    #[arg(long = "allow-provider")]
    allow_providers: Vec<String>,
    /// Allow one exact mode for a locally allowed provider; repeat to allow more.
    #[arg(long = "allow-mode", value_name = "PROVIDER=MODE")]
    allow_modes: Vec<String>,
    /// Allow one exact thinking option for a locally allowed provider; repeat to allow more.
    #[arg(long = "allow-thinking", value_name = "PROVIDER=OPTION")]
    allow_thinking: Vec<String>,
    /// Permit the advertised Codex planning control for an allowed provider.
    #[arg(long = "allow-plan-mode", value_name = "PROVIDER")]
    allow_plan_mode: Vec<String>,
    /// Permit an advertised speed tier for an allowed provider.
    #[arg(long = "allow-service-tier", value_name = "PROVIDER=TIER")]
    allow_service_tier: Vec<String>,
    /// Discover exact directory targets for the workspaces in this grant.
    #[arg(long)]
    report_target_paths: bool,
    /// Allow triggers to create a managed worktree from their exact granted directory.
    #[arg(long, requires = "report_target_paths")]
    allow_trigger_worktrees: bool,
    /// Permit exact native approval settings from a local JSON grant file.
    #[arg(long)]
    native_approval_grants: Option<PathBuf>,
    /// Permit in-turn guidance for an exact locally allowed Pi or OMP provider.
    #[arg(long = "allow-busy-steering", value_name = "PROVIDER")]
    allow_busy_steering: Vec<String>,
    /// Supply the default conversation reply tool on providers configured for Hub MCP.
    #[arg(long)]
    implicit_replies: bool,
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u64).range(1..=10))]
    poll_seconds: u64,
    #[arg(long)]
    once: bool,
    /// Report permitted launch choices and exit without claiming work.
    #[arg(long, conflicts_with_all = ["once", "launch_contract"])]
    catalog_only: bool,
    /// Complete opted-in Hub jobs through the execution MCP endpoint.
    #[arg(long)]
    finish_execution_mcp: bool,
    /// Complete opted-in project jobs through the session MCP endpoint.
    #[arg(long, conflicts_with = "finish_execution_mcp")]
    finish_session_mcp: bool,
    /// Stage attachments from signed Hub job offers in private local files.
    #[arg(long)]
    stage_attachments: bool,
    /// Advertise exact allowed agent configurations from a local JSON file.
    #[arg(long)]
    launch_contract: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Claim {
    job: Option<Job>,
}
#[derive(Clone, Deserialize)]
struct Job {
    run_id: Uuid,
    lease_token: String,
    workspace: String,
    #[serde(default)]
    experiment_schedule: Option<pilsner_domain::experiment::HubExperimentSchedule>,
    expected_cwd: Option<String>,
    #[serde(default)]
    worktree: Option<Worktree>,
    agent: AgentConfig,
    prompt: String,
    deadline_ms: i64,
    idle_timeout_ms: Option<u64>,
    #[serde(default)]
    output_schema: Option<Value>,
    #[serde(default)]
    execution_mcp: Option<Value>,
    #[serde(default)]
    session_mcp: Option<Value>,
    #[serde(default)]
    trigger_mcp: Option<TriggerOffer>,
    #[serde(default)]
    steering: bool,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default = "empty_attachments")]
    attachments: Value,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct TriggerOffer {
    path: String,
    token: String,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case", deny_unknown_fields)]
enum Worktree {
    BranchOff {
        #[serde(rename = "newBranch")]
        new_branch: String,
        base: Option<String>,
    },
    CheckoutBranch {
        branch: String,
    },
    CheckoutPr {
        #[serde(rename = "prNumber")]
        pr_number: u64,
    },
}

#[derive(Debug)]
struct MissingTriggerFinish;

impl std::fmt::Display for MissingTriggerFinish {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the agent did not finish its Hub trigger execution")
    }
}

impl std::error::Error for MissingTriggerFinish {}
fn empty_attachments() -> Value {
    Value::Array(Vec::new())
}
#[derive(Clone, Deserialize, PartialEq)]
struct AgentConfig {
    provider: String,
    model: Option<String>,
    mode: Option<String>,
    #[serde(rename = "thinkingOptionId")]
    thinking: Option<String>,
    #[serde(default)]
    options: serde_json::Map<String, Value>,
}
#[derive(Deserialize)]
struct Workspace {
    id: String,
    archived: bool,
    cwd: Option<String>,
    kind: Option<String>,
    #[serde(rename = "projectId")]
    project: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Agent {
    id: String,
    workspace_id: String,
    provider: String,
    archived: bool,
    status: String,
    model: Option<String>,
    session_id: Option<String>,
    mode_id: Option<String>,
    thinking_option_id: Option<String>,
    #[serde(default)]
    provider_options: serde_json::Map<String, Value>,
    #[serde(default)]
    busy_steering: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    seq: i64,
    kind: String,
    agent_id: String,
    data: Value,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendReceipt {
    message_id: String,
    accepted: bool,
    delivery_error: Option<String>,
    delivery_status: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    run_id: Uuid,
    workspace: String,
    reuse: bool,
    agent_id: Option<String>,
    message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attachment_context: Option<String>,
}

struct Connector {
    options: Options,
    http: Client,
    bearer: String,
    hub: Url,
    worker: Uuid,
    registration: Option<Registration>,
    execute_jobs: bool,
    experiment_schedules: BTreeSet<String>,
    workspaces: BTreeSet<String>,
    providers: BTreeSet<String>,
    modes: AllowedSettings,
    thinking: AllowedSettings,
    plan_mode: BTreeSet<String>,
    service_tier: AllowedSettings,
    busy_steering: BTreeSet<String>,
    native_approval: native_approval::Grants,
    launch_contract: Option<launch_contract::Contract>,
    launch_catalog: launch_catalog::Catalog,
}

const PROCESS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CLI_BYTES: usize = 2_097_152;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

enum InitialOutput {
    AwaitingPrompt,
    Text(Option<String>),
}

impl InitialOutput {
    fn observe(&mut self, event: &Event, cursor: i64, prompt: &str) -> bool {
        // A gap or rewind can hide a missing prompt or change the meaning of
        // streamed text; do not reconstruct an output from ambiguous history.
        if event.seq != cursor + 1 || event.kind == "rewind" {
            return false;
        }
        match self {
            Self::AwaitingPrompt => {
                if event.kind != "user_message" || event.data["text"] != prompt {
                    return false;
                }
                *self = Self::Text(Some(String::new()));
            }
            Self::Text(text) => match event.kind.as_str() {
                "user_message" => return false,
                "text_delta" => {
                    if let Some((text, delta)) = text.as_mut().zip(event.data["text"].as_str())
                        && delta.len() <= MAX_OUTPUT_BYTES - text.len()
                    {
                        text.push_str(delta);
                    } else {
                        *text = None;
                    }
                }
                _ => {}
            },
        }
        true
    }

    fn finish(self) -> Option<Value> {
        let Self::Text(Some(text)) = self else {
            return None;
        };
        let value: Value = serde_json::from_str(&text).ok()?;
        (value.is_object() && serde_json::to_vec(&value).ok()?.len() <= MAX_OUTPUT_BYTES)
            .then_some(value)
    }
}

#[derive(Debug)]
struct Refused(&'static str);

#[derive(Debug)]
struct RegistrationChanged;

impl std::fmt::Display for RegistrationChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Saved Hub registration changed or is unavailable; connector stopped")
    }
}
impl std::error::Error for RegistrationChanged {}

async fn read_registration(home: &Path) -> Result<Registration> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || load(&home))
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
        .ok_or_else(|| RegistrationChanged.into())
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Refused {}

fn require(allowed: bool, reason: &'static str) -> Result<()> {
    if !allowed {
        return Err(Refused(reason).into());
    }
    Ok(())
}

impl Connector {
    async fn new(options: Options) -> Result<Self> {
        let workspaces: BTreeSet<_> = options.allow_workspaces.iter().cloned().collect();
        let providers: BTreeSet<_> = options.allow_providers.iter().cloned().collect();
        let experiment_schedules: BTreeSet<_> =
            options.allow_experiment_schedules.iter().cloned().collect();
        ensure!(
            experiment_schedules.len() <= 32
                && experiment_schedules.iter().all(|id| {
                    pilsner_domain::experiment::HubExperimentSchedule::valid_schedule_id(id)
                })
                && (experiment_schedules.is_empty() || (!workspaces.is_empty() && cfg!(unix))),
            "Provide up to 32 exact schedule IDs and an active saved workspace grant"
        );
        let modes = AllowedSettings::parse(&options.allow_modes, &providers)?;
        let thinking = AllowedSettings::parse(&options.allow_thinking, &providers)?;
        let registration = if options.saved {
            ensure!(
                options.hub.is_none()
                    && options.worker.is_none()
                    && [
                        "PILSNER_HUB_URL",
                        "PILSNER_HUB_WORKER_ID",
                        "PILSNER_HUB_WORKER_TOKEN"
                    ]
                    .iter()
                    .all(|name| std::env::var_os(name).is_none()),
                "--saved cannot be combined with explicit Hub credentials or worker settings"
            );
            Some(read_registration(&options.pilsner_home).await?)
        } else {
            None
        };
        let (origin, worker, bearer) = if let Some(saved) = &registration {
            ensure!(
                workspaces == saved.workspaces,
                "--allow-workspace must match the saved workspace grant"
            );
            ensure!(
                workspaces.is_empty() == (providers.is_empty() && experiment_schedules.is_empty()),
                "Provide --allow-provider or --allow-experiment-schedule with workspace grants; identity-only mode takes no allows"
            );
            (saved.origin.as_str(), saved.id, saved.token.clone())
        } else {
            ensure!(
                !workspaces.is_empty() && !providers.is_empty(),
                "Explicit mode requires --allow-workspace and --allow-provider"
            );
            let origin = options
                .hub
                .as_deref()
                .context("set --hub or PILSNER_HUB_URL")?;
            let worker = options
                .worker
                .as_deref()
                .context("set --worker or PILSNER_HUB_WORKER_ID")?
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid Hub worker ID"))?;
            let bearer = std::env::var("PILSNER_HUB_WORKER_TOKEN")
                .context("set PILSNER_HUB_WORKER_TOKEN")?;
            (origin, worker, bearer)
        };
        ensure!(
            providers.iter().all(|provider| !provider.trim().is_empty()),
            "invalid provider allowlist"
        );
        let hub = Url::parse(origin).map_err(|_| anyhow::anyhow!("invalid Hub URL"))?;
        ensure!(
            hub.username().is_empty()
                && hub.password().is_none()
                && hub.query().is_none()
                && hub.fragment().is_none(),
            "Hub URL cannot contain credentials, query parameters, or fragments"
        );
        ensure!(hub.path() == "/", "Hub URL must be the service origin");
        let local = hub.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        ensure!(
            hub.scheme() == "https" || (local && hub.scheme() == "http"),
            "use HTTPS except for a loopback Hub"
        );
        ensure!(
            (24..=1024).contains(&bearer.len()),
            "invalid Hub worker credential"
        );
        let launch_contract = options
            .launch_contract
            .as_deref()
            .map(launch_contract::Contract::read)
            .transpose()?;
        let plan_mode: BTreeSet<_> = options.allow_plan_mode.iter().cloned().collect();
        ensure!(
            plan_mode.is_subset(&providers),
            "planning controls require an allowed provider"
        );
        let service_tier = AllowedSettings::parse(&options.allow_service_tier, &providers)?;
        let busy_steering: BTreeSet<_> = options.allow_busy_steering.iter().cloned().collect();
        ensure!(
            busy_steering.is_subset(&providers),
            "busy steering requires an allowed provider"
        );
        let native_approval = options
            .native_approval_grants
            .as_deref()
            .map(|path| native_approval::Grants::read(path, &providers))
            .transpose()?
            .unwrap_or_default();
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            // Native provider startup and the first Hub observation can both
            // exceed the short status budget on a cold host. Keep the
            // connector request bounded while allowing that initial launch.
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            bearer,
            hub,
            worker,
            registration,
            execute_jobs: !providers.is_empty(),
            experiment_schedules,
            workspaces,
            providers,
            modes,
            thinking,
            plan_mode,
            service_tier,
            busy_steering,
            native_approval,
            launch_contract,
            launch_catalog: Default::default(),
            options,
        })
    }

    fn url(&self, suffix: &str) -> Result<Url> {
        self.hub
            .join(&format!("v1/workers/{}{suffix}", self.worker))
            .context("invalid Hub worker endpoint")
    }

    async fn check_registration(&self) -> Result<()> {
        if let Some(expected) = &self.registration
            && read_registration(&self.options.pilsner_home).await? != *expected
        {
            return Err(RegistrationChanged.into());
        }
        Ok(())
    }

    async fn once(&self) -> Result<bool> {
        self.check_registration().await?;
        if self.registration.is_none() {
            return self.poll().await;
        }
        // Dropping the poll future also kills an in-flight local CLI process.
        // A request the daemon already accepted may still finish.
        let watch = async {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                self.check_registration().await?;
            }
        };
        tokio::select! {
            biased;
            result = watch => result,
            result = self.poll() => result,
        }
    }

    async fn poll(&self) -> Result<bool> {
        if self.execute_jobs {
            // Older Hubs can still dispatch jobs without the choices endpoint.
            let _ = self.launch_catalog.publish(self).await;
        }
        if let Some(contract) = &self.launch_contract {
            contract.publish(self).await?;
        }
        let claim_path = if !self.execute_jobs && !self.experiment_schedules.is_empty() {
            "/claim-experiment"
        } else {
            "/claim"
        };
        let request = self.http.post(self.url(claim_path)?);
        let request = if self.experiment_schedules.is_empty() {
            request
        } else {
            request.header(
                "x-pilsner-experiment-schedules",
                self.experiment_schedules
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(","),
            )
        };
        let request = if self.execute_jobs {
            request
                .header("x-pilsner-project-binding", "1")
                .header("x-pilsner-agent-idle", "1")
                .header("x-pilsner-step-output", "1")
                .header("x-pilsner-trigger-mcp", "1")
        } else {
            request
        };
        let request = if self.execute_jobs && self.options.implicit_replies {
            request.header("x-pilsner-trigger-implicit-replies", "1")
        } else {
            request
        };
        let request = if self.execute_jobs && self.options.finish_session_mcp {
            request.header("x-pilsner-session-mcp", "1")
        } else if self.execute_jobs && self.options.finish_execution_mcp {
            request.header("x-pilsner-execution-mcp", "1")
        } else {
            request
        };
        let claim: Claim = request
            .bearer_auth(&self.bearer)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
            .context("invalid Hub job")?;
        let Some(job) = claim.job else {
            return Ok(false);
        };
        if let Some(target) = &job.experiment_schedule {
            experiment_schedule::dispatch(self, &job, target).await?;
            return Ok(true);
        }
        if !self.execute_jobs {
            return Ok(false);
        }
        if ((job.agent.provider == "codex" && job.trigger_mcp.is_some())
            || (job.trigger_mcp.is_none() && self.busy_steering.contains(&job.agent.provider)))
            && !job.steering
            && job.worktree.is_none()
        {
            let (done, stopped) = tokio::sync::watch::channel(false);
            let main = async {
                let result = self.run_job(&job).await;
                done.send_replace(true);
                result
            };
            let (main, steering) = tokio::join!(main, self.steer_during(&job, stopped));
            main?;
            steering?;
        } else {
            self.run_job(&job).await?;
        }
        Ok(true)
    }

    async fn run_job(&self, job: &Job) -> Result<()> {
        let capability = if self.options.finish_session_mcp || self.options.finish_execution_mcp {
            execution_mcp::Capability::from_job(self, job, self.options.finish_session_mcp)?
        } else {
            None
        };
        // Renewal runs independently of local command and timeline latency. If Hub no
        // longer accepts the lease, stop submitting requests under it.
        let renewal = async {
            loop {
                tokio::time::sleep(Duration::from_secs(8)).await;
                self.report(job, "running", None, false, None).await?;
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let outcome = tokio::select! {
            result = self.execute(job) => result,
            result = renewal => return result,
        };
        match outcome {
            Ok(("succeeded", agent, _, output)) if capability.is_some() => {
                match execution_mcp::finish(self, job, &agent, capability.as_ref().unwrap(), output)
                    .await?
                {
                    execution_mcp::Completion::Finished => {}
                    execution_mcp::Completion::InvalidOutput => {
                        self.report(job, "failed", Some(&agent), false, None)
                            .await?;
                    }
                }
            }
            Ok((status, agent, session, output)) => {
                match self
                    .report(job, status, Some(&agent), session, output)
                    .await
                {
                    Err(error) if error.is::<MissingTriggerFinish>() => {
                        self.report(
                            job,
                            "failed",
                            Some(&agent),
                            false,
                            Some(json!({"reason":"Agent did not call finish_execution"})),
                        )
                        .await?;
                    }
                    outcome => outcome?,
                }
            }
            Err(error) if error.is::<Refused>() => {
                self.report(
                    job,
                    "interrupted",
                    None,
                    false,
                    job.output_schema
                        .is_none()
                        .then(|| json!({"reason":error.to_string()})),
                )
                .await?;
            }
            // The journal and daemon receipt let the same worker recover an ambiguous
            // submission after the lease expires, with the original idempotency key.
            Err(error) => return Err(error),
        }
        Ok(())
    }

    async fn steer_during(
        &self,
        parent: &Job,
        mut stopped: tokio::sync::watch::Receiver<bool>,
    ) -> Result<()> {
        let journal = self.options.state.join(format!("{}.json", parent.run_id));
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(200)) => {},
                _ = stopped.changed() => return Ok(()),
            }
            if *stopped.borrow() || now() >= parent.deadline_ms {
                return Ok(());
            }
            let Ok(entry) = tokio::fs::read(&journal).await else {
                continue;
            };
            let entry: Entry =
                serde_json::from_slice(&entry).context("invalid local job journal")?;
            let Some(id) = &entry.agent_id else {
                continue;
            };
            let Ok(agent) = self.check_agent(id, parent).await else {
                continue;
            };
            let allow_plain = parent.trigger_mcp.is_none();
            if agent.status != "running"
                || agent.session_id.is_none()
                || (allow_plain && !agent.busy_steering)
            {
                continue;
            }
            if parent.expected_cwd.is_some() {
                if self.check_workspace(parent).await.is_err() {
                    continue;
                }
                let _ = self.launch_catalog.publish(self).await;
            }
            self.check_registration().await?;
            let response = self
                .http
                .post(self.url(&format!("/runs/{}/steer", parent.run_id))?)
                .bearer_auth(&self.bearer)
                .json(&if allow_plain {
                    json!({"lease_token":parent.lease_token,"allow_plain":true})
                } else {
                    json!({"lease_token":parent.lease_token})
                })
                .send()
                .await?;
            // Older Hubs have no active-claim endpoint; ordinary idle continuation remains intact.
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                return Ok(());
            }
            let Some(job) = response.error_for_status()?.json::<Claim>().await?.job else {
                continue;
            };
            require(
                job.steering
                    && job.run_id != parent.run_id
                    && job.workspace == parent.workspace
                    && job.expected_cwd == parent.expected_cwd
                    && job.agent == parent.agent
                    && job.agent_id.as_deref() == Some(id)
                    && job.deadline_ms <= parent.deadline_ms
                    && match (&job.trigger_mcp, &parent.trigger_mcp) {
                        (Some(child), Some(parent)) => {
                            child.path == parent.path && child.token == parent.token
                        }
                        (None, None) => allow_plain,
                        _ => false,
                    },
                "invalid scoped steering lease",
            )?;
            self.run_job(&job).await?;
        }
    }

    async fn execute(&self, job: &Job) -> Result<(&'static str, String, bool, Option<Value>)> {
        require(
            self.launch_contract
                .as_ref()
                .is_none_or(|contract| contract.permits(job)),
            "job settings are not in the worker launch contract",
        )?;
        let schema_json = if let Some(schema) = &job.output_schema {
            require(
                job.agent_id.is_none(),
                "structured output requires a fresh agent",
            )?;
            let encoded = serde_json::to_string(schema)?;
            require(
                schema.is_object() && encoded.len() <= MAX_OUTPUT_BYTES,
                "invalid structured output schema",
            )?;
            Some(encoded)
        } else {
            None
        };
        require(
            self.workspaces.contains(&job.workspace),
            "workspace is not enabled locally",
        )?;
        require(
            self.providers.contains(&job.agent.provider),
            "provider is not enabled locally",
        )?;
        let approval = pilsner_domain::native_approval::select(&job.agent.options)
            .map_err(|message| anyhow::anyhow!("{message}"))?;
        require(
            approval.as_ref().is_none_or(|(_, options)| {
                self.native_approval.permits(&job.agent.provider, options)
            }),
            "requested native approval settings are not enabled locally",
        )?;
        require(
            job.agent
                .options
                .iter()
                .all(|(key, val)| match key.as_str() {
                    "plan_mode" => val.is_boolean() && self.plan_mode.contains(&job.agent.provider),
                    "service_tier" => val.as_str().is_some_and(|tier| {
                        self.service_tier.permits(&job.agent.provider, Some(tier))
                    }),
                    _ => pilsner_domain::native_approval::adapter(key).is_some(),
                }),
            "requested provider option is not enabled locally",
        )?;
        require(
            self.modes
                .permits(&job.agent.provider, job.agent.mode.as_deref())
                && self
                    .thinking
                    .permits(&job.agent.provider, job.agent.thinking.as_deref()),
            "requested mode or thinking option is not enabled locally",
        )?;
        ensure!(now() < job.deadline_ms, "job deadline has passed");
        self.prepare_workspace(job).await?;
        let workspace_job;
        let job = if let Some(directive) = &job.worktree {
            workspace_job = self.checkout_job(job, directive).await?;
            &workspace_job
        } else {
            job
        };
        let plan = attachments::Plan::new(self, job)?;
        let attachment_context = plan.as_ref().map(|plan| plan.context.clone());
        let prompt = match &attachment_context {
            Some(context) => format!("{}{context}", job.prompt),
            None => job.prompt.clone(),
        };
        require(
            prompt.len() <= 128 * 1024,
            "Hub prompt exceeds the local launch limit",
        )?;

        let entry_path = self.options.state.join(format!("{}.json", job.run_id));
        let mut saved = match tokio::fs::read(&entry_path).await {
            Ok(data) => {
                serde_json::from_slice::<Entry>(&data).context("invalid local job journal")?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(id) = &job.agent_id {
                    let agent = self.check_agent(id, job).await?;
                    require(
                        (agent.status == "idle" || (job.steering && agent.status == "running"))
                            && agent.session_id.is_some(),
                        "continuation agent does not have an idle provider session",
                    )?;
                }
                let saved = Entry {
                    run_id: job.run_id,
                    workspace: job.workspace.clone(),
                    reuse: job.agent_id.is_some(),
                    agent_id: job.agent_id.clone(),
                    message_id: None,
                    output_schema: job.output_schema.clone(),
                    attachment_context: attachment_context.clone(),
                };
                self.save(&entry_path, &saved).await?;
                saved
            }
            Err(error) => return Err(error).context("read local job journal"),
        };
        require(
            saved.run_id == job.run_id
                && saved.workspace == job.workspace
                && saved.reuse == job.agent_id.is_some()
                && saved.output_schema == job.output_schema
                && saved.attachment_context == attachment_context
                && (!saved.reuse || saved.agent_id == job.agent_id),
            "local job journal does not match the claim",
        )?;
        ensure!(now() < job.deadline_ms, "job deadline has passed");
        self.report(job, "running", None, false, None).await?;
        let _staged = if let Some(plan) = plan {
            Some(plan.stage(self, job).await?)
        } else {
            None
        };
        ensure!(now() < job.deadline_ms, "job deadline has passed");
        if saved.reuse && saved.message_id.is_none() {
            let agent = saved
                .agent_id
                .as_deref()
                .context("continuation agent missing")?;
            self.check_agent(agent, job).await?;
            if job.expected_cwd.is_some() || attachment_context.is_some() {
                self.check_workspace(job).await?;
            }
            let sent: SendReceipt = if job.steering {
                let mut args = vec!["send", agent, "--behavior", "steer"];
                if job.trigger_mcp.is_none() {
                    args.push("--hub-steer-only");
                }
                args.extend(["--", &prompt]);
                self.cli(Some(job.run_id), &args).await?
            } else if attachment_context.is_some() {
                self.cli_with_prompt(
                    Some(job.run_id),
                    &["send", agent, "--prompt-file", "-"],
                    Some(&prompt),
                )
                .await?
            } else {
                self.cli(Some(job.run_id), &["send", agent, "--", &prompt])
                    .await?
            };
            ensure!(
                sent.accepted && daemon_id(&sent.message_id, "msg_"),
                "invalid local send receipt"
            );
            if job.steering && job.trigger_mcp.is_none() {
                require(
                    sent.delivery_error.is_none()
                        && sent.delivery_status.as_deref() != Some("queued"),
                    "active turn did not accept the Hub follow-up",
                )?;
            }
            saved.message_id = Some(sent.message_id);
            self.save(&entry_path, &saved).await?;
        } else if saved.agent_id.is_none() {
            let mut args = vec![
                "run",
                "--no-wait",
                "--workspace",
                &job.workspace,
                "--provider",
                &job.agent.provider,
            ];
            if let Some(model) = job.agent.model.as_deref() {
                args.extend(["--model", model]);
            }
            if let Some(mode) = job.agent.mode.as_deref() {
                args.extend(["--mode", mode]);
            }
            if let Some(thinking) = job.agent.thinking.as_deref() {
                args.extend(["--thinking", thinking]);
            }
            if let Some(plan) = job.agent.options.get("plan_mode").and_then(Value::as_bool) {
                args.extend(["--plan-mode", if plan { "true" } else { "false" }]);
            }
            if let Some(tier) = job
                .agent
                .options
                .get("service_tier")
                .and_then(Value::as_str)
            {
                args.extend(["--service-tier", tier]);
            }
            if let Some(schema) = schema_json.as_deref() {
                args.extend(["--hub-output-schema-json", schema]);
            }
            let approval_json = approval
                .as_ref()
                .map(|(_, set)| serde_json::to_string(set))
                .transpose()?;
            if let Some(approval_json) = approval_json.as_deref() {
                args.extend(["--hub-native-approval-json", approval_json]);
            }
            let trigger_launch = if let Some(offer) = &job.trigger_mcp {
                let expected = format!("/trigger-sessions/{}/mcp", job.run_id);
                require(
                    offer.path == expected
                        && offer.token.len() == 64
                        && offer.token.bytes().all(|b| b.is_ascii_hexdigit())
                        && offer.token != self.bearer
                        && offer.token != job.lease_token,
                    "invalid trigger tool capability",
                )?;
                let url = self.hub.join(&expected)?;
                require(
                    url.origin() == self.hub.origin(),
                    "invalid trigger tool origin",
                )?;
                args.push("--hub-trigger-mcp");
                Some(json!({"url":url.as_str(),"token":offer.token}).to_string())
            } else {
                None
            };
            let stdin = if attachment_context.is_some() {
                args.extend(["--prompt-file", "-"]);
                Some(prompt.as_str())
            } else {
                args.extend(["--", &prompt]);
                None
            };
            if job.expected_cwd.is_some() || attachment_context.is_some() {
                self.check_workspace(job).await?;
            }
            let agent: Agent = self
                .cli_launch(
                    Some(job.run_id),
                    &args,
                    stdin,
                    trigger_launch.as_deref(),
                    None,
                )
                .await?;
            check_identity(&agent, job)?;
            self.check_settings(&agent, job)?;
            saved.agent_id = Some(agent.id);
            self.save(&entry_path, &saved).await?;
        }
        let agent = saved
            .agent_id
            .as_deref()
            .context("daemon did not identify an agent")?;
        self.report(job, "running", Some(agent), false, None)
            .await?;
        let mut cursor = 0;
        // A newly created agent belongs to this run alone. On an existing agent wait
        // for the exact queued message; earlier or later turns cannot settle this run.
        let mut matched = !saved.reuse;
        let mut turn_id = None;
        let mut output = job
            .output_schema
            .as_ref()
            .map(|_| InitialOutput::AwaitingPrompt);
        let mut last_observation = None;
        let delay = observation_delay(self.options.poll_seconds, job.idle_timeout_ms);
        loop {
            ensure!(now() < job.deadline_ms, "job deadline has passed");
            self.check_agent(agent, job).await?;
            let after = cursor.to_string();
            let events: Vec<Event> = self.cli(None, &["logs", agent, "--after", &after]).await?;
            let page_full = events.len() == 250;
            for event in events {
                ensure!(
                    event.agent_id == agent && event.seq > cursor,
                    "invalid local agent event sequence"
                );
                if let Some(output) = &mut output
                    && !output.observe(&event, cursor, &prompt)
                {
                    return Ok(("failed", agent.into(), false, None));
                }
                cursor = event.seq;
                if !matched {
                    matched = matches_continuation(&event, saved.message_id.as_deref());
                    if matched && job.steering {
                        turn_id = event.data["turnId"].as_str().map(str::to_owned);
                        ensure!(
                            turn_id.is_some(),
                            "steering receipt did not identify a provider turn"
                        );
                    }
                    continue;
                }
                if job.steering && event.data["turnId"].as_str() != turn_id.as_deref() {
                    continue;
                }
                match event.kind.as_str() {
                    "completed" => {
                        let output = if let Some(output) = output {
                            let Some(output) = output.finish() else {
                                return Ok(("failed", agent.into(), false, None));
                            };
                            Some(output)
                        } else {
                            None
                        };
                        let session = self.check_agent(agent, job).await?.session_id.is_some();
                        return Ok(("succeeded", agent.into(), session, output));
                    }
                    "failed" => return Ok(("failed", agent.into(), false, None)),
                    "cancelled" | "interrupted" | "stopped" => {
                        return Ok(("interrupted", agent.into(), false, None));
                    }
                    _ => {}
                }
            }
            if !page_full {
                if job.steering
                    && matched
                    && job.trigger_mcp.is_some()
                    && self.steering_finished(job).await?
                {
                    return Ok(("succeeded", agent.into(), true, None));
                }
                if job.idle_timeout_ms.is_some() && matched && cursor > 0 {
                    // Read status after reaching the live end of this run's timeline.
                    let current = self.check_agent(agent, job).await?;
                    if let Some(observation) =
                        Observation::new(&current.status, cursor, last_observation)
                    {
                        self.report_with_observation(
                            job,
                            "running",
                            Some(agent),
                            false,
                            None,
                            Some(observation),
                        )
                        .await?;
                        last_observation = Some(observation);
                    }
                }
                tokio::time::sleep(delay).await;
            }
        }
    }

    async fn checkout_job(&self, job: &Job, directive: &Worktree) -> Result<Job> {
        require(
            self.options.allow_trigger_worktrees
                && job.expected_cwd.is_some()
                && !job.steering
                && job.agent_id.is_none()
                && job.output_schema.is_none()
                && job.attachments.as_array().is_some_and(Vec::is_empty),
            "derived worktrees require an explicitly allowed fresh trigger directory",
        )?;
        let source = self.inspect_workspace(job).await?;
        require(
            !source.archived && source.project.is_some(),
            "worktree source is not active",
        )?;
        let identity: Value = self.cli(None, &["daemon", "status"]).await?;
        let server = identity["serverId"]
            .as_str()
            .filter(|id| daemon_id(id, "srv_"))
            .filter(|_| identity["status"] == "running")
            .context("local daemon identity unavailable")?;
        let mut args = vec!["worktree", "create", "--mode"];
        let number;
        match directive {
            Worktree::BranchOff { new_branch, base } => {
                args.extend(["branch-off", "--new-branch", new_branch]);
                if let Some(base) = base {
                    args.extend(["--base", base]);
                }
            }
            Worktree::CheckoutBranch { branch } => {
                args.extend(["checkout-branch", "--branch", branch])
            }
            Worktree::CheckoutPr { pr_number } => {
                number = pr_number.to_string();
                args.extend(["checkout-pr", "--pr-number", &number]);
            }
        }
        self.report(job, "running", None, false, None).await?;
        let created: Value = self
            .cli_launch(
                Some(job.run_id),
                &args,
                None,
                None,
                Some((&job.workspace, server)),
            )
            .await?;
        let workspace = created["workspaceId"]
            .as_str()
            .filter(|id| {
                id.strip_prefix("wks_").is_some_and(|part| {
                    part.len() == 16 && part.bytes().all(|b| b.is_ascii_hexdigit())
                })
            })
            .filter(|id| *id != job.workspace)
            .context("created worktree has no distinct workspace")?;
        let cwd = created["worktreePath"]
            .as_str()
            .filter(|cwd| Path::new(cwd).is_absolute() && !cwd.chars().any(char::is_control))
            .context("invalid created worktree directory")?;
        let mut derived = job.clone();
        derived.workspace = workspace.into();
        derived.expected_cwd = Some(cwd.into());
        let actual = self.inspect_workspace(&derived).await?;
        require(
            !actual.archived
                && actual.kind.as_deref() == Some("worktree")
                && actual.project == source.project
                && created["projectId"].as_str() == source.project.as_deref()
                && created["parentWorkspaceId"] == job.workspace,
            "created worktree is outside the granted source workspace",
        )?;
        self.check_workspace(job).await?;
        Ok(derived)
    }

    async fn inspect_workspace(&self, job: &Job) -> Result<Workspace> {
        let authorized: Workspace = self
            .cli(None, &["workspace", "inspect", "--", &job.workspace])
            .await?;
        require(
            authorized.id == job.workspace,
            "daemon returned a different workspace",
        )?;
        if let Some(expected) = &job.expected_cwd {
            require(
                Path::new(expected).is_absolute()
                    && !expected.chars().any(char::is_control)
                    && authorized.cwd.as_deref() == Some(expected.as_str()),
                "local workspace directory does not match the authorized binding",
            )?;
        }
        Ok(authorized)
    }

    async fn steering_finished(&self, job: &Job) -> Result<bool> {
        self.check_registration().await?;
        let state: Value = self
            .http
            .post(self.url(&format!("/runs/{}/steering-finished", job.run_id))?)
            .bearer_auth(&self.bearer)
            .json(&json!({"lease_token":job.lease_token}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        state["finished"]
            .as_bool()
            .context("invalid steering completion status")
    }

    async fn check_workspace(&self, job: &Job) -> Result<()> {
        require(
            !self.inspect_workspace(job).await?.archived,
            "local workspace is not active",
        )
    }

    async fn prepare_workspace(&self, job: &Job) -> Result<()> {
        let workspace = self.inspect_workspace(job).await?;
        let Some(id) = &job.agent_id else {
            return require(!workspace.archived, "local workspace is not active");
        };
        let agent = self.inspect_agent(id, job).await?;
        if workspace.archived || agent.archived {
            require(
                agent.status == "idle" && agent.session_id.is_some(),
                "archived continuation does not have an idle provider session",
            )?;
            // Recheck the active Hub lease before mutating the registered workspace.
            self.report(job, "running", None, false, None).await?;
            if workspace.archived {
                let _: Value = self
                    .cli(None, &["workspace", "restore", "--", &workspace.id])
                    .await?;
            }
            let agent = self.inspect_agent(id, job).await?;
            if agent.archived {
                self.report(job, "running", None, false, None).await?;
                let _: Value = self.cli(None, &["agent", "restore", "--", id]).await?;
            }
            self.check_workspace(job).await?;
            self.check_agent(id, job).await?;
        }
        Ok(())
    }

    async fn inspect_agent(&self, id: &str, job: &Job) -> Result<Agent> {
        require(daemon_id(id, "agt_"), "invalid local agent ID")?;
        let agent: Agent = self.cli(None, &["agent", "inspect", id]).await?;
        require(agent.id == id, "daemon returned a different agent")?;
        check_binding(&agent, job)?;
        self.check_settings(&agent, job)?;
        Ok(agent)
    }

    async fn check_agent(&self, id: &str, job: &Job) -> Result<Agent> {
        let agent = self.inspect_agent(id, job).await?;
        require(!agent.archived, "local continuation agent is archived")?;
        Ok(agent)
    }

    fn check_settings(&self, agent: &Agent, job: &Job) -> Result<()> {
        require(
            agent.provider_options == job.agent.options
                && self.modes.matches(
                    &agent.provider,
                    job.agent.mode.as_deref(),
                    agent.mode_id.as_deref(),
                )
                && self.thinking.matches(
                    &agent.provider,
                    job.agent.thinking.as_deref(),
                    agent.thinking_option_id.as_deref(),
                ),
            "local agent mode or provider options do not match the authorized settings",
        )
    }

    async fn report(
        &self,
        job: &Job,
        status: &str,
        agent_id: Option<&str>,
        session_available: bool,
        output: Option<Value>,
    ) -> Result<()> {
        self.report_with_observation(job, status, agent_id, session_available, output, None)
            .await
    }

    async fn report_with_observation(
        &self,
        job: &Job,
        status: &str,
        agent_id: Option<&str>,
        session_available: bool,
        output: Option<Value>,
        observation: Option<Observation>,
    ) -> Result<()> {
        self.check_registration().await?;
        let endpoint = self.url(&format!("/runs/{}", job.run_id))?;
        let body = json!({"lease_token":job.lease_token,"status":status,
            "agent_id":agent_id,"session_available":session_available,"output":output});
        let server = if status == "running" && agent_id.is_some() && observation.is_none() {
            self.cli::<Value>(None, &["daemon", "status"])
                .await
                .ok()
                .filter(|value| value["status"] == "running")
                .and_then(|value| {
                    value["serverId"]
                        .as_str()
                        .filter(|id| daemon_id(id, "srv_"))
                        .map(str::to_owned)
                })
        } else {
            None
        };
        let send = || {
            let request = self
                .http
                .post(endpoint.clone())
                .bearer_auth(&self.bearer)
                .json(&body);
            let request = if let Some(server) = &server {
                request.header("x-pilsner-session-server", server)
            } else {
                request
            };
            match observation {
                Some(observation) => request
                    .header("x-pilsner-agent-state", observation.state)
                    .header("x-pilsner-agent-sequence", observation.sequence.to_string()),
                None => request,
            }
            .send()
        };
        let first = send().await;
        if status == "succeeded"
            && job.trigger_mcp.is_some()
            && first.as_ref().is_ok_and(|response| {
                response.status() == reqwest::StatusCode::CONFLICT
                    && response
                        .headers()
                        .get("x-pilsner-trigger-outcome")
                        .is_some_and(|value| value == "missing-finish")
            })
        {
            return Err(MissingTriggerFinish.into());
        }
        let Err(error) = first.and_then(reqwest::Response::error_for_status) else {
            return Ok(());
        };
        // Hub accepts an identical report under the original lease. Retry
        // just that report, never a claim or a local agent operation.
        let transient = error.is_timeout()
            || error.is_connect()
            || matches!(
                error.status().map(|s| s.as_u16()),
                Some(408 | 502 | 503 | 504)
            );
        if !transient || now() >= job.deadline_ms {
            return Err(error.into());
        }
        tokio::time::sleep(Duration::from_millis(125)).await;
        ensure!(now() < job.deadline_ms, "job deadline has passed");
        self.check_registration().await?;
        send().await?.error_for_status()?;
        Ok(())
    }

    async fn save(&self, path: &Path, value: &Entry) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let temporary = path.with_extension(format!("{}.tmp", Uuid::new_v4().simple()));
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .await?;
        file.write_all(&serde_json::to_vec(value)?).await?;
        file.sync_all().await?;
        drop(file);
        tokio::fs::rename(temporary, path).await?;
        let dir = tokio::fs::File::open(&self.options.state).await?;
        dir.sync_all().await?;
        Ok(())
    }

    async fn cli<T: DeserializeOwned>(&self, key: Option<Uuid>, args: &[&str]) -> Result<T> {
        self.cli_with_prompt(key, args, None).await
    }

    async fn cli_with_prompt<T: DeserializeOwned>(
        &self,
        key: Option<Uuid>,
        args: &[&str],
        prompt: Option<&str>,
    ) -> Result<T> {
        self.cli_launch(key, args, prompt, None, None).await
    }

    async fn cli_launch<T: DeserializeOwned>(
        &self,
        key: Option<Uuid>,
        args: &[&str],
        prompt: Option<&str>,
        trigger_mcp: Option<&str>,
        scoped_workspace: Option<(&str, &str)>,
    ) -> Result<T> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        self.check_registration().await?;
        let mut command = tokio::process::Command::new(&self.options.pilsner);
        command
            .arg("--home")
            .arg(&self.options.pilsner_home)
            .arg("--json")
            .stdin(if prompt.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env_remove("PILSNER_HOST")
            .env_remove("PILSNER_PASSWORD")
            .env_remove("PILSNER_HUB_WORKER_TOKEN")
            .env_remove("PILSNER_HUB_API_KEY")
            .env_remove("PILSNER_HUB_WORKER_ID")
            .env_remove("PILSNER_HUB_URL")
            .env_remove("PILSNER_HUB_BOOTSTRAP_TOKEN")
            .env_remove("PILSNER_INTERNAL_HUB_TRIGGER_MCP")
            .env_remove("PILSNER_WORKSPACE_ID")
            .env_remove("PILSNER_AGENT_ID")
            .env_remove("PILSNER_AGENT_SERVER_ID")
            .kill_on_drop(true);
        if let Some(trigger_mcp) = trigger_mcp {
            command.env("PILSNER_INTERNAL_HUB_TRIGGER_MCP", trigger_mcp);
        }
        if let Some((workspace, server)) = scoped_workspace {
            command
                .env("PILSNER_WORKSPACE_ID", workspace)
                .env("PILSNER_AGENT_SERVER_ID", server);
        }
        if let Some(key) = key {
            command.arg("--key").arg(key.to_string());
        }
        let mut child = command
            .args(args)
            .spawn()
            .context("start the local Pilsner CLI")?;
        let mut stdout = child
            .stdout
            .take()
            .context("cannot read local Pilsner output")?
            .take((MAX_CLI_BYTES + 1) as u64);
        let mut stdin = child.stdin.take();
        let data = tokio::time::timeout(PROCESS_TIMEOUT, async {
            let mut data = Vec::new();
            let write = async {
                if let Some(prompt) = prompt {
                    let mut stdin = stdin.take().context("cannot write local Pilsner input")?;
                    stdin.write_all(prompt.as_bytes()).await?;
                }
                Ok::<(), anyhow::Error>(())
            };
            let read = async {
                stdout.read_to_end(&mut data).await?;
                Ok::<(), anyhow::Error>(())
            };
            tokio::try_join!(write, read)?;
            ensure!(
                data.len() <= MAX_CLI_BYTES,
                "local Pilsner output exceeded 2 MiB"
            );
            ensure!(
                child.wait().await?.success(),
                "local Pilsner command failed"
            );
            Ok::<_, anyhow::Error>(data)
        })
        .await
        .context("local Pilsner command timed out")??;
        serde_json::from_slice(&data)
            .map_err(|_| anyhow::anyhow!("local Pilsner returned an invalid response"))
    }
}

#[derive(Default)]
struct AllowedSettings(BTreeMap<String, BTreeSet<String>>);

impl AllowedSettings {
    fn parse(flags: &[String], providers: &BTreeSet<String>) -> Result<Self> {
        ensure!(flags.len() <= 128, "too many mode or thinking permissions");
        let mut result = Self::default();
        for flag in flags {
            let (provider, setting) = flag
                .split_once('=')
                .context("use PROVIDER=VALUE for mode and thinking permissions")?;
            ensure!(
                setting_id(provider) && setting_id(setting) && providers.contains(provider),
                "invalid mode or thinking permission; allow that provider explicitly and use exact IDs"
            );
            ensure!(
                result
                    .0
                    .entry(provider.into())
                    .or_default()
                    .insert(setting.into()),
                "duplicate mode or thinking permission"
            );
        }
        Ok(result)
    }

    fn permits(&self, provider: &str, value: Option<&str>) -> bool {
        value.is_none_or(|value| {
            self.0
                .get(provider)
                .is_some_and(|values| values.contains(value))
        })
    }

    fn matches(&self, provider: &str, requested: Option<&str>, actual: Option<&str>) -> bool {
        self.permits(provider, actual)
            && requested.is_none_or(|requested| actual == Some(requested))
    }
}

fn matches_continuation(event: &Event, message: Option<&str>) -> bool {
    message.is_some_and(|id| {
        event.kind == "user_message" && event.data["clientMessageId"].as_str() == Some(id)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Observation {
    state: &'static str,
    sequence: i64,
}

impl Observation {
    fn new(status: &str, sequence: i64, previous: Option<Self>) -> Option<Self> {
        let state = match status {
            "idle" => "idle",
            "closed" | "error" => return None,
            _ => "active",
        };
        let next = Self { state, sequence };
        (sequence >= 0
            && previous.is_none_or(|previous| next != previous && sequence >= previous.sequence))
        .then_some(next)
    }
}

fn observation_delay(poll_seconds: u64, idle_timeout_ms: Option<u64>) -> Duration {
    let regular = Duration::from_secs(poll_seconds);
    idle_timeout_ms.map_or(regular, |timeout| {
        regular.min(Duration::from_millis((timeout / 4).max(100)))
    })
}

fn daemon_id(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn check_identity(agent: &Agent, job: &Job) -> Result<()> {
    check_binding(agent, job)?;
    require(!agent.archived, "local continuation agent is archived")
}

fn check_binding(agent: &Agent, job: &Job) -> Result<()> {
    require(
        daemon_id(&agent.id, "agt_")
            && agent.workspace_id == job.workspace
            && agent.provider == job.agent.provider
            && job
                .agent
                .model
                .as_ref()
                .is_none_or(|model| agent.model.as_ref() == Some(model)),
        "local agent does not match the authorized workspace and provider",
    )
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut options = Options::parse();
    if options.stage_attachments {
        options.state = std::path::absolute(&options.state)
            .context("cannot resolve private attachment staging")?;
    }
    let connector = Connector::new(options).await?;
    let _lock = if connector.options.stage_attachments {
        attachments::lock(&connector.options.state)?
    } else {
        tokio::fs::create_dir_all(&connector.options.state)
            .await
            .context("create connector state directory")?;
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(connector.options.state.join("connector.lock"))?;
        lock.try_lock()
            .context("connector state is locked by another process")?;
        lock
    };
    if connector.options.catalog_only {
        ensure!(
            connector.execute_jobs,
            "Reporting launch choices requires a workspace execution grant"
        );
        connector.check_registration().await?;
        return connector.launch_catalog.publish(&connector).await;
    }
    if connector.options.once {
        let _ = connector.once().await?;
        return Ok(());
    }
    loop {
        tokio::select! {
          _=tokio::signal::ctrl_c()=>break,
          result=connector.once()=>if let Err(error) = result {
            if error.is::<RegistrationChanged>() {
                return Err(error);
            }
            eprintln!("Pilsner Hub connector could not complete its last poll or report; will retry.");
          }
        }
        tokio::time::sleep(Duration::from_secs(connector.options.poll_seconds)).await;
    }
    Ok(())
}

#[cfg(test)]
mod permission_tests {
    use super::*;

    #[test]
    fn local_permissions_require_exact_safe_ids_and_an_allowed_provider() {
        let providers = BTreeSet::from(["codex".to_owned()]);
        for invalid in [
            "other=full",
            "codex=*",
            "codex=--option",
            "codex=full=other",
            "codex=two words",
            "codex=",
        ] {
            assert!(AllowedSettings::parse(&[invalid.into()], &providers).is_err());
        }
        assert!(
            AllowedSettings::parse(&["codex=read".into(), "codex=read".into()], &providers)
                .is_err()
        );
        let allowed =
            AllowedSettings::parse(&["codex=read".into(), "codex=edit".into()], &providers)
                .unwrap();
        assert!(allowed.permits("codex", Some("read")));
        assert!(!allowed.permits("other", Some("read")));
        assert!(!allowed.permits("codex", Some("READ")));
    }

    #[test]
    fn actual_explicit_settings_require_approval_even_when_the_job_omits_them() {
        let empty = AllowedSettings::default();
        assert!(empty.matches("codex", None, None));
        assert!(!empty.matches("codex", None, Some("full")));
        let allowed = AllowedSettings::parse(
            &["codex=read".into(), "codex=edit".into()],
            &BTreeSet::from(["codex".into()]),
        )
        .unwrap();
        assert!(allowed.matches("codex", None, Some("read")));
        assert!(allowed.matches("codex", Some("read"), Some("read")));
        assert!(!allowed.matches("codex", Some("read"), Some("edit")));
        assert!(!allowed.matches("codex", Some("read"), None));
    }
}

#[cfg(test)]
mod idle_tests {
    use super::*;

    #[test]
    fn stale_cursor_and_unchanged_idle_are_never_progress() {
        let active = Observation::new("running", 4, None).unwrap();
        assert_eq!(active.state, "active");
        let idle = Observation::new("idle", 4, Some(active)).unwrap();
        assert_eq!(idle.state, "idle");
        assert!(Observation::new("idle", 4, Some(idle)).is_none());
        assert!(Observation::new("idle", 3, Some(idle)).is_none());
        assert!(Observation::new("idle", 5, Some(idle)).is_some());
        assert!(Observation::new("error", 5, Some(idle)).is_none());
        assert!(Observation::new("idle", -1, None).is_none());
    }

    #[test]
    fn only_the_exact_continuation_prompt_opens_observation() {
        let mut event = Event {
            seq: 99,
            kind: "user_message".into(),
            agent_id: "fixture-agent".into(),
            data: json!({"clientMessageId":"previous"}),
        };
        assert!(!matches_continuation(&event, Some("current")));
        event.data = json!({});
        assert!(!matches_continuation(&event, None));
        event.data = json!({"clientMessageId":"current"});
        assert!(matches_continuation(&event, Some("current")));
        event.kind = "text_delta".into();
        assert!(!matches_continuation(&event, Some("current")));
    }

    #[test]
    fn short_idle_timeouts_use_bounded_polling_without_changing_legacy_jobs() {
        assert_eq!(observation_delay(5, None), Duration::from_secs(5));
        assert_eq!(observation_delay(5, Some(800)), Duration::from_millis(200));
        assert_eq!(observation_delay(5, Some(1)), Duration::from_millis(100));
        assert_eq!(observation_delay(1, Some(60_000)), Duration::from_secs(1));
    }
}
