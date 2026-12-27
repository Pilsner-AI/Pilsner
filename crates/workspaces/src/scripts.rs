use crate::config::{self, ScriptKind};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::oneshot,
};

const LOG_LIMIT: usize = 64 * 1024;
const MAX_SERVICES: usize = 64;

#[derive(Deserialize)]
struct Script {
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    trusted: bool,
    timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
struct ServiceStart {
    name: String,
    #[serde(default)]
    allocate_port: bool,
    #[serde(flatten)]
    script: Script,
}

#[derive(Deserialize)]
struct ServiceStop {
    name: String,
}

#[derive(Default)]
struct Service {
    pid: Option<u32>,
    port: Option<u16>,
    exit: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stop: Option<oneshot::Sender<()>>,
}

type ServiceMap = HashMap<(PathBuf, String), Arc<Mutex<Service>>>;
static SERVICES: LazyLock<Mutex<ServiceMap>> = LazyLock::new(Default::default);

// A cancelled setup future must also stop a command's process group.
struct RunningScript(Child);

impl Drop for RunningScript {
    fn drop(&mut self) {
        if self.0.id().is_some() {
            terminate(&mut self.0);
        }
    }
}

pub async fn execute(root: &Path, action: &str, args: Value) -> Result<Value> {
    match action {
        "script.run" => run_observed(root, args, |_| {}).await,
        "service.start" => {
            let mut arg: ServiceStart = super::decode(args)?;
            if arg.name.is_empty() || arg.name.len() > 128 {
                bail!("invalid service name");
            }
            let mut port = None;
            if arg.allocate_port {
                let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
                let allocated = listener.local_addr()?.port();
                arg.script
                    .env
                    .insert("PORT".to_owned(), allocated.to_string());
                port = Some(allocated);
            }
            let mut builder = command(root, arg.script)?;
            let key = (root.to_owned(), arg.name.clone());
            let mut sessions = SERVICES.lock().unwrap_or_else(|e| e.into_inner());
            sessions.retain(|_, state| {
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .exit
                    .is_none()
            });
            if sessions.contains_key(&key) {
                bail!("workspace service is already active");
            }
            if sessions.len() == MAX_SERVICES {
                bail!("workspace service quota reached");
            }
            let mut child = builder.spawn().context("start workspace service")?;
            let pid = child.id();
            let a = child.stdout.take().context("capture service stdout")?;
            let b = child.stderr.take().context("capture service stderr")?;
            let (stop, stopped) = oneshot::channel();
            let state = Arc::new(Mutex::new(Service {
                pid,
                port,
                stop: Some(stop),
                ..Default::default()
            }));
            sessions.insert(key, state.clone());
            let stdout = state.clone();
            tokio::spawn(drain(a, move |chunk| {
                append(
                    &mut stdout.lock().unwrap_or_else(|e| e.into_inner()).stdout,
                    chunk,
                )
            }));
            let stderr = state.clone();
            tokio::spawn(drain(b, move |chunk| {
                append(
                    &mut stderr.lock().unwrap_or_else(|e| e.into_inner()).stderr,
                    chunk,
                )
            }));
            tokio::spawn(async move {
                let code = tokio::select! {
                    biased;
                    status = child.wait() => status.ok().and_then(|status| status.code()).unwrap_or(-1),
                    _ = stopped => {
                        terminate(&mut child);
                        child.wait().await.ok().and_then(|status| status.code()).unwrap_or(-1)
                    }
                };
                state.lock().unwrap_or_else(|e| e.into_inner()).exit = Some(code);
            });
            Ok(json!({"name":arg.name, "pid":pid, "port":port}))
        }
        "service.stop" => {
            let arg: ServiceStop = super::decode(args)?;
            let key = (root.to_owned(), arg.name);
            let state = SERVICES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .cloned()
                .context("workspace service does not exist")?;
            let stop = state.lock().unwrap_or_else(|e| e.into_inner()).stop.take();
            let stopped = stop.is_some_and(|stop| stop.send(()).is_ok());
            Ok(json!({"stopping":stopped}))
        }
        "script.list" | "service.list" => {
            let report = config::read(root).await?;
            let mut services = Vec::new();
            let sessions = SERVICES.lock().unwrap_or_else(|e| e.into_inner());
            for ((path, name), service) in sessions.iter() {
                if path == root {
                    let service = service.lock().unwrap_or_else(|e| e.into_inner());
                    services.push(json!({
                        "name":name, "pid":service.pid, "port":service.port, "exit_code":service.exit,
                        "stdout":String::from_utf8_lossy(&service.stdout),
                        "stderr":String::from_utf8_lossy(&service.stderr),
                    }));
                }
            }
            services.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            let (configs, error) = match report.config() {
                Ok(config) => (config, None),
                Err(error) => (None, Some(error.to_string())),
            };
            let definitions: Vec<Value> = configs.into_iter().flat_map(|config| &config.scripts)
                .filter(|(_, config)| action == "script.list" || config.kind == ScriptKind::Service)
                .map(|(name, config)| {
                    let live = services.iter().find(|service| service["name"].as_str() == Some(name));
                    let running = live.is_some_and(|service| service["exit_code"].is_null());
                    let port = live.and_then(|service| service["port"].as_u64()).or(config.port.map(u64::from));
                    json!({"scriptName":name, "type":config.kind, "hostname":"127.0.0.1", "port":port,
                        "lifecycle":if running { "running" } else { "stopped" }, "health":null,
                        "exitCode":live.and_then(|service| service["exit_code"].as_i64()), "terminalId":null})
                }).collect();
            let config =
                json!({"selected":report.selected, "conflict":report.conflict, "error":error});
            if action == "service.list" {
                Ok(json!({"services":services,"configured":definitions,"config":config}))
            } else {
                Ok(json!({"scripts":definitions,"config":config}))
            }
        }
        _ => bail!("unknown workspace action: {action}"),
    }
}

pub(crate) async fn run_observed(
    root: &Path,
    args: Value,
    progress: impl FnMut(&[u8]) + Send,
) -> Result<Value> {
    let script: Script = super::decode(args)?;
    let lifetime = Duration::from_secs(script.timeout_secs.unwrap_or(60).clamp(1, 900));
    let mut job = RunningScript(
        command(root, script)?
            .spawn()
            .context("start workspace script")?,
    );
    let child = &mut job.0;
    let stdout = Arc::new(Mutex::new(Vec::new()));
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let a = child.stdout.take().context("capture script stdout")?;
    let b = child.stderr.take().context("capture script stderr")?;
    let progress = Mutex::new(progress);
    let run = tokio::time::timeout(lifetime, async {
        let out = drain(a, |chunk| {
            append(&mut stdout.lock().unwrap_or_else(|e| e.into_inner()), chunk);
            progress.lock().unwrap_or_else(|e| e.into_inner())(chunk);
        });
        let err = drain(b, |chunk| {
            append(&mut stderr.lock().unwrap_or_else(|e| e.into_inner()), chunk);
            progress.lock().unwrap_or_else(|e| e.into_inner())(chunk);
        });
        let (status, (), ()) = tokio::join!(child.wait(), out, err);
        status
    })
    .await;
    let status = match run {
        Ok(status) => status?,
        Err(_) => {
            terminate(child);
            let _ = child.wait().await;
            bail!("workspace script exceeded its deadline")
        }
    };
    Ok(json!({
        "success":status.success(), "exit_code":status.code(),
        "stdout":String::from_utf8_lossy(&stdout.lock().unwrap_or_else(|e| e.into_inner())),
        "stderr":String::from_utf8_lossy(&stderr.lock().unwrap_or_else(|e| e.into_inner())),
    }))
}

fn command(root: &Path, script: Script) -> Result<Command> {
    if !script.trusted {
        bail!("workspace script execution requires a trusted source");
    }
    if script.program.is_empty() {
        bail!("workspace script must name an executable");
    }
    let mut command = Command::new(script.program);
    command
        .args(script.args)
        .envs(script.env)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    Ok(command)
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // Each managed script has its own process group.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
    }
    let _ = child.start_kill();
}

fn append(buffer: &mut Vec<u8>, chunk: &[u8]) {
    let remove = (buffer.len() + chunk.len()).saturating_sub(LOG_LIMIT);
    if remove > 0 {
        buffer.drain(..remove);
    }
    buffer.extend_from_slice(chunk);
}

async fn drain(mut read: impl AsyncRead + Unpin, mut write: impl FnMut(&[u8])) {
    let mut data = [0; 8 * 1024];
    while let Ok(count) = read.read(&mut data).await {
        if count == 0 {
            break;
        }
        write(&data[..count]);
    }
}
