use anyhow::{Context, Result, ensure};
use clap::Parser;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    net::IpAddr,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "pilsner-hub-connector",
    about = "Dispatch Hub jobs to a local Pilsner daemon"
)]
struct Options {
    #[arg(long, env = "PILSNER_HUB_URL")]
    hub: Url,
    #[arg(long, env = "PILSNER_HUB_WORKER_ID")]
    worker: Uuid,
    #[arg(long, env = "PILSNER_HOME")]
    pilsner_home: PathBuf,
    #[arg(long)]
    state: PathBuf,
    #[arg(long, default_value = "pilsner")]
    pilsner: OsString,
    #[arg(long = "allow-workspace", required = true)]
    allow_workspaces: Vec<String>,
    #[arg(long = "allow-provider", required = true)]
    allow_providers: Vec<String>,
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u64).range(1..=10))]
    poll_seconds: u64,
    #[arg(long)]
    once: bool,
}

#[derive(Deserialize)]
struct Claim {
    job: Option<Job>,
}
#[derive(Deserialize)]
struct Job {
    run_id: Uuid,
    lease_token: String,
    workspace: String,
    expected_cwd: Option<String>,
    agent: AgentConfig,
    prompt: String,
    deadline_ms: i64,
    #[serde(default)]
    agent_id: Option<String>,
}
#[derive(Deserialize)]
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
}

#[derive(Serialize, Deserialize)]
struct Entry {
    run_id: Uuid,
    workspace: String,
    reuse: bool,
    agent_id: Option<String>,
    message_id: Option<String>,
}

struct Connector {
    options: Options,
    http: Client,
    bearer: String,
    workspaces: BTreeSet<String>,
    providers: BTreeSet<String>,
}

const PROCESS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CLI_BYTES: usize = 2_097_152;

#[derive(Debug)]
struct Refused(&'static str);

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
    fn new(options: Options, bearer: String) -> Result<Self> {
        let hub = &options.hub;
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
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            bearer,
            workspaces: options.allow_workspaces.iter().cloned().collect(),
            providers: options.allow_providers.iter().cloned().collect(),
            options,
        })
    }

    fn url(&self, suffix: &str) -> Result<Url> {
        self.options
            .hub
            .join(&format!("v1/workers/{}{suffix}", self.options.worker))
            .context("invalid Hub worker endpoint")
    }

    async fn once(&self) -> Result<bool> {
        let claim: Claim = self
            .http
            .post(self.url("/claim")?)
            .header("x-pilsner-project-binding", "1")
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
        // Renewal runs independently of local command and timeline latency. If Hub no
        // longer accepts the lease, stop submitting requests under it.
        let renewal = async {
            loop {
                tokio::time::sleep(Duration::from_secs(8)).await;
                self.report(&job, "running", None, false, None).await?;
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let outcome = tokio::select! {
            result = self.execute(&job) => result,
            result = renewal => return result.map(|_| true),
        };
        match outcome {
            Ok((status, agent, session)) => {
                self.report(&job, status, Some(&agent), session, None)
                    .await?
            }
            Err(error) if error.is::<Refused>() => {
                self.report(
                    &job,
                    "interrupted",
                    None,
                    false,
                    Some(json!({"reason":error.to_string()})),
                )
                .await?;
            }
            // The journal and daemon receipt let the same worker recover an ambiguous
            // submission after the lease expires, with the original idempotency key.
            Err(error) => return Err(error),
        }
        Ok(true)
    }

    async fn execute(&self, job: &Job) -> Result<(&'static str, String, bool)> {
        require(
            self.workspaces.contains(&job.workspace),
            "workspace is not enabled locally",
        )?;
        require(
            self.providers.contains(&job.agent.provider),
            "provider is not enabled locally",
        )?;
        require(
            job.agent.mode.is_none()
                && job.agent.thinking.is_none()
                && job.agent.options.is_empty(),
            "daemon CLI cannot apply this job's requested provider options",
        )?;
        ensure!(now() < job.deadline_ms, "job deadline has passed");
        self.check_workspace(job).await?;

        let entry_path = self.options.state.join(format!("{}.json", job.run_id));
        let mut saved = match tokio::fs::read(&entry_path).await {
            Ok(data) => {
                serde_json::from_slice::<Entry>(&data).context("invalid local job journal")?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(id) = &job.agent_id {
                    let agent = self.check_agent(id, job).await?;
                    require(
                        agent.status == "idle" && agent.session_id.is_some(),
                        "continuation agent does not have an idle provider session",
                    )?;
                }
                let saved = Entry {
                    run_id: job.run_id,
                    workspace: job.workspace.clone(),
                    reuse: job.agent_id.is_some(),
                    agent_id: job.agent_id.clone(),
                    message_id: None,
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
                && (!saved.reuse || saved.agent_id == job.agent_id),
            "local job journal does not match the claim",
        )?;
        ensure!(now() < job.deadline_ms, "job deadline has passed");
        self.report(job, "running", None, false, None).await?;
        ensure!(now() < job.deadline_ms, "job deadline has passed");
        if saved.reuse && saved.message_id.is_none() {
            let agent = saved
                .agent_id
                .as_deref()
                .context("continuation agent missing")?;
            self.check_agent(agent, job).await?;
            if job.expected_cwd.is_some() {
                self.check_workspace(job).await?;
            }
            let sent: SendReceipt = self
                .cli(Some(job.run_id), &["send", agent, "--", &job.prompt])
                .await?;
            ensure!(
                sent.accepted && daemon_id(&sent.message_id, "msg_"),
                "invalid local send receipt"
            );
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
            args.extend(["--", &job.prompt]);
            if job.expected_cwd.is_some() {
                self.check_workspace(job).await?;
            }
            let agent: Agent = self.cli(Some(job.run_id), &args).await?;
            check_identity(&agent, job)?;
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
                cursor = event.seq;
                if !matched {
                    matched = event.kind == "user_message"
                        && event.data["clientMessageId"].as_str() == saved.message_id.as_deref();
                    continue;
                }
                match event.kind.as_str() {
                    "completed" => {
                        let session = self.check_agent(agent, job).await?.session_id.is_some();
                        return Ok(("succeeded", agent.into(), session));
                    }
                    "failed" => return Ok(("failed", agent.into(), false)),
                    "cancelled" | "interrupted" | "stopped" => {
                        return Ok(("interrupted", agent.into(), false));
                    }
                    _ => {}
                }
            }
            if !page_full {
                tokio::time::sleep(Duration::from_secs(self.options.poll_seconds)).await;
            }
        }
    }

    async fn check_workspace(&self, job: &Job) -> Result<()> {
        let authorized: Workspace = self
            .cli(None, &["workspace", "inspect", "--", &job.workspace])
            .await?;
        require(
            authorized.id == job.workspace && !authorized.archived,
            "local workspace is not active",
        )?;
        if let Some(expected) = &job.expected_cwd {
            require(
                Path::new(expected).is_absolute()
                    && !expected.chars().any(char::is_control)
                    && authorized.cwd.as_deref() == Some(expected.as_str()),
                "local workspace directory does not match the authorized binding",
            )?;
        }
        Ok(())
    }

    async fn check_agent(&self, id: &str, job: &Job) -> Result<Agent> {
        require(daemon_id(id, "agt_"), "invalid local agent ID")?;
        let agent: Agent = self.cli(None, &["agent", "inspect", id]).await?;
        require(agent.id == id, "daemon returned a different agent")?;
        check_identity(&agent, job)?;
        Ok(agent)
    }

    async fn report(
        &self,
        job: &Job,
        status: &str,
        agent_id: Option<&str>,
        session_available: bool,
        output: Option<Value>,
    ) -> Result<()> {
        let endpoint = self.url(&format!("/runs/{}", job.run_id))?;
        let body = json!({"lease_token":job.lease_token,"status":status,
            "agent_id":agent_id,"session_available":session_available,"output":output});
        let send = || {
            self.http
                .post(endpoint.clone())
                .bearer_auth(&self.bearer)
                .json(&body)
                .send()
        };
        let Err(error) = send().await.and_then(reqwest::Response::error_for_status) else {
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
        use tokio::io::AsyncReadExt;
        let mut command = tokio::process::Command::new(&self.options.pilsner);
        command
            .arg("--home")
            .arg(&self.options.pilsner_home)
            .arg("--json")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env_remove("PILSNER_HOST")
            .env_remove("PILSNER_PASSWORD")
            .env_remove("PILSNER_HUB_WORKER_TOKEN")
            .env_remove("PILSNER_HUB_BOOTSTRAP_TOKEN")
            .kill_on_drop(true);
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
        let data = tokio::time::timeout(PROCESS_TIMEOUT, async {
            let mut data = Vec::new();
            stdout.read_to_end(&mut data).await?;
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

fn daemon_id(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn check_identity(agent: &Agent, job: &Job) -> Result<()> {
    require(
        daemon_id(&agent.id, "agt_")
            && agent.workspace_id == job.workspace
            && agent.provider == job.agent.provider
            && job
                .agent
                .model
                .as_ref()
                .is_none_or(|model| agent.model.as_ref() == Some(model))
            && !agent.archived,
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
    let options = Options::parse();
    let bearer =
        std::env::var("PILSNER_HUB_WORKER_TOKEN").context("set PILSNER_HUB_WORKER_TOKEN")?;
    let connector = Connector::new(options, bearer)?;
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
    if connector.options.once {
        let _ = connector.once().await?;
        return Ok(());
    }
    loop {
        tokio::select! {
          _=tokio::signal::ctrl_c()=>break,
          result=connector.once()=>if result.is_err() {
            eprintln!("Pilsner Hub connector could not complete its last poll or report; will retry.");
          }
        }
        tokio::time::sleep(Duration::from_secs(connector.options.poll_seconds)).await;
    }
    Ok(())
}
