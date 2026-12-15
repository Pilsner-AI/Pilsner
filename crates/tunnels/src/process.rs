use crate::{
    PortLease, Ports, Profile, Provider, STARTUP, Stability, TunnelError, TunnelStatus, failure,
};
use serde_json::Value;
use std::{collections::HashSet, path::Path, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::{Mutex, mpsc, watch},
    task::JoinSet,
    time::{sleep, timeout},
};

const PROBE: Duration = Duration::from_secs(4);
const GRACE: Duration = Duration::from_secs(1);
const PROBE_BYTES: u64 = 64 * 1024;
const LINE_BYTES: usize = 4 * 1024;

struct Launch {
    args: Vec<String>,
    public: Option<String>,
    _port: Option<PortLease>,
}

pub(crate) async fn run(
    profile: Profile,
    ports: Arc<Ports>,
    allocation: Arc<Mutex<()>>,
    mut stop: watch::Receiver<bool>,
    status: &watch::Sender<TunnelStatus>,
) -> Result<(), TunnelError> {
    let launch = tokio::select! {
        biased;
        () = stopping(&mut stop) => return Ok(()),
        launch = prepare(&profile, ports, allocation) => launch?,
    };
    if *stop.borrow() {
        return Ok(());
    }
    let mut child = spawn(&profile.binary, &launch.args)?;
    let (send, mut lines) = mpsc::channel(16);
    let mut readers = JoinSet::new();
    let stdout = child
        .child
        .stdout
        .take()
        .ok_or_else(|| failure("Tunnel output is unavailable."))?;
    let stderr = child
        .child
        .stderr
        .take()
        .ok_or_else(|| failure("Tunnel output is unavailable."))?;
    readers.spawn(read_lines(stdout, send.clone()));
    readers.spawn(read_lines(stderr, send));
    let deadline = sleep(STARTUP);
    tokio::pin!(deadline);
    let mut ready = false;
    let mut has_lines = true;
    loop {
        tokio::select! {
            biased;
            () = stopping(&mut stop) => {
                child.stop().await?;
                return Ok(());
            }
            result = child.wait() => {
                let exit = result.map_err(|_| failure("Could not wait for the tunnel process."))?;
                return match (ready, exit.success()) {
                    (true, true) => Ok(()),
                    (true, false) => Err(failure("Tunnel process exited unexpectedly.")),
                    (false, _) => Err(failure("Tunnel process exited before it became ready.")),
                };
            }
            () = &mut deadline, if !ready => {
                child.stop().await?;
                return Err(failure("Tunnel did not become ready before the startup deadline."));
            }
            line = lines.recv(), if has_lines => {
                let Some(line) = line else {
                    has_lines = false;
                    continue;
                };
                if !ready && let Some((url, stability)) = endpoint(&launch, &line) {
                    ready = true;
                    status.send_replace(TunnelStatus::Ready { url, stability });
                }
            }
        }
    }
}

async fn stopping(stop: &mut watch::Receiver<bool>) {
    if !*stop.borrow_and_update() {
        let _ = stop.changed().await;
    }
}

async fn prepare(
    profile: &Profile,
    ports: Arc<Ports>,
    allocation: Arc<Mutex<()>>,
) -> Result<Launch, TunnelError> {
    match profile.provider {
        Provider::Cloudflared => Ok(Launch {
            args: vec![
                "tunnel".into(),
                "--no-autoupdate".into(),
                "--config".into(),
                "/dev/null".into(),
                "--url".into(),
                profile.target(),
            ],
            public: None,
            _port: None,
        }),
        Provider::TailscaleFunnel => {
            let state = probe(&profile.binary, &["status", "--json"]).await?;
            let dns = tailscale_dns(&state)?;
            let _allocation = allocation.lock().await;
            let status = probe(&profile.binary, &["funnel", "status", "--json"]).await?;
            let mut occupied = HashSet::new();
            occupied_ports(&status, &mut occupied, 0)?;
            let (port, lease) = ports.take(&occupied)?;
            let public = if port == 443 {
                format!("https://{dns}")
            } else {
                format!("https://{dns}:{port}")
            };
            Ok(Launch {
                args: vec!["funnel".into(), format!("--https={port}"), profile.target()],
                public: Some(public),
                _port: Some(lease),
            })
        }
    }
}

fn tailscale_dns(raw: &Value) -> Result<&str, TunnelError> {
    if raw["BackendState"] != "Running" {
        return Err(failure("Tailscale is not running or connected."));
    }
    let node = &raw["Self"];
    let name = node["DNSName"].as_str().unwrap_or("").trim_end_matches('.');
    let valid = name.len() <= 253
        && name
            .strip_suffix(".ts.net")
            .is_some_and(|prefix| prefix.contains('.') && prefix.split('.').all(valid_label));
    if !valid {
        return Err(failure("Tailscale did not report a valid MagicDNS name."));
    }
    const CAPS: [&str; 4] = [
        "funnel",
        "https://tailscale.com/cap/funnel",
        "https://tailscale.com/cap/funnel-v1",
        "https://tailscale.com/cap/funnel-ports",
    ];
    let has = CAPS.iter().any(|cap| {
        node["Capabilities"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == *cap))
            || node["CapMap"]
                .get(*cap)
                .is_some_and(|v| v.is_array() || v.is_object() || v == true)
    });
    if !has {
        return Err(failure("This Tailscale node does not have Funnel access."));
    }
    Ok(name)
}

fn occupied_ports(raw: &Value, out: &mut HashSet<u16>, depth: usize) -> Result<(), TunnelError> {
    let invalid = || failure("Tailscale did not report a valid Funnel configuration.");
    let map = raw.as_object().filter(|_| depth <= 4).ok_or_else(invalid)?;
    for (field, value) in map {
        match field.as_str() {
            "TCP" | "Web" | "AllowFunnel" => {
                if value.is_null() {
                    continue;
                }
                let handlers = value.as_object().ok_or_else(invalid)?;
                for (key, enabled) in handlers {
                    if field == "AllowFunnel" && enabled == false {
                        continue;
                    }
                    let suffix = key.rsplit(':').next().ok_or_else(invalid)?;
                    let port = suffix
                        .parse::<u16>()
                        .ok()
                        .filter(|p| *p != 0)
                        .ok_or_else(invalid)?;
                    out.insert(port);
                }
            }
            "Foreground" => {
                if value.is_null() {
                    continue;
                }
                for session in value.as_object().ok_or_else(invalid)?.values() {
                    occupied_ports(session, out, depth + 1)?;
                }
            }
            "Services" => {
                // Service listeners need not use the node's DNS name. Never guess which ports they own.
                if !value.is_null() && !value.as_object().is_some_and(|values| values.is_empty()) {
                    return Err(invalid());
                }
            }
            _ => return Err(invalid()),
        }
    }
    Ok(())
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn endpoint(launch: &Launch, line: &str) -> Option<(String, Stability)> {
    if let Some(public) = &launch.public {
        return line
            .trim()
            .to_ascii_lowercase()
            .starts_with("available on the internet")
            .then(|| (public.clone(), Stability::Stable));
    }
    for (offset, scheme) in line.match_indices("https://") {
        let tail = &line[offset + scheme.len()..];
        let end = tail
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-')
            .unwrap_or(tail.len());
        let dns = &tail[..end];
        if tail[end..].starts_with([':', '@', '%']) {
            continue;
        }
        if dns
            .strip_suffix(".trycloudflare.com")
            .is_some_and(|name| name != "api" && valid_label(name))
        {
            return Some((format!("https://{dns}"), Stability::Ephemeral));
        }
    }
    None
}

async fn read_lines(mut reader: impl AsyncRead + Unpin, send: mpsc::Sender<String>) {
    let mut buffer = [0; 1024];
    let mut line = Vec::new();
    let mut discard = false;
    while let Ok(n) = reader.read(&mut buffer).await {
        if n == 0 {
            break;
        }
        for byte in &buffer[..n] {
            if *byte == b'\n' {
                if !discard
                    && !line.is_empty()
                    && send
                        .send(String::from_utf8_lossy(&line).into_owned())
                        .await
                        .is_err()
                {
                    return;
                }
                line.clear();
                discard = false;
            } else if !discard {
                if line.len() == LINE_BYTES {
                    discard = true;
                } else {
                    line.push(*byte);
                }
            }
        }
    }
    if !discard && !line.is_empty() {
        let _ = send.send(String::from_utf8_lossy(&line).into_owned()).await;
    }
}

async fn probe(binary: &Path, args: &[&str]) -> Result<Value, TunnelError> {
    let mut child = spawn(binary, args)?;
    let stdout = child
        .child
        .stdout
        .take()
        .ok_or_else(|| failure("Tailscale status output is unavailable."))?;
    let stderr = child
        .child
        .stderr
        .take()
        .ok_or_else(|| failure("Tailscale status output is unavailable."))?;
    timeout(PROBE, async {
        let mut stdout_data = Vec::new();
        let mut stderr_data = Vec::new();
        let mut stdout = stdout.take(PROBE_BYTES + 1);
        let mut stderr = stderr.take(PROBE_BYTES + 1);
        let (a, b) = tokio::try_join!(
            stdout.read_to_end(&mut stdout_data),
            stderr.read_to_end(&mut stderr_data)
        )
        .map_err(|_| failure("Could not read Tailscale status."))?;
        if a as u64 > PROBE_BYTES || b as u64 > PROBE_BYTES {
            return Err(failure("Tailscale status exceeded the output limit."));
        }
        let status = child
            .wait()
            .await
            .map_err(|_| failure("Could not wait for Tailscale status."))?;
        if !status.success() {
            return Err(failure("Tailscale status returned an error."));
        }
        serde_json::from_slice(&stdout_data)
            .map_err(|_| failure("Tailscale status returned invalid JSON."))
    })
    .await
    .map_err(|_| failure("Tailscale status did not finish in time."))?
}

struct ManagedChild {
    child: Child,
    running: Option<u32>,
}

impl ManagedChild {
    async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let result = self.child.wait().await;
        if result.is_ok() {
            self.running = None;
        }
        result
    }

    async fn stop(&mut self) -> Result<(), TunnelError> {
        #[cfg(target_os = "linux")]
        self.signal(libc::SIGTERM);
        if let Ok(result) = timeout(GRACE, self.wait()).await {
            return result
                .map(|_| ())
                .map_err(|_| failure("Could not close the tunnel process."));
        }
        #[cfg(target_os = "linux")]
        self.signal(libc::SIGKILL);
        let _ = self.child.start_kill();
        timeout(GRACE, self.wait())
            .await
            .ok()
            .and_then(Result::ok)
            .map(|_| ())
            .ok_or_else(|| failure("Could not close the tunnel process."))
    }

    #[cfg(target_os = "linux")]
    fn signal(&self, signal: i32) {
        if let Some(pid) = self.running {
            // Only signal the isolated process group created for this child.
            unsafe {
                libc::kill(-(pid as libc::pid_t), signal);
            }
        }
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        self.signal(libc::SIGKILL);
    }
}

fn spawn(binary: &Path, args: &[impl AsRef<std::ffi::OsStr>]) -> Result<ManagedChild, TunnelError> {
    let meta = binary
        .metadata()
        .map_err(|_| failure("The configured tunnel executable is missing."))?;
    if !meta.is_file() {
        return Err(failure(
            "The configured tunnel executable is not a regular file.",
        ));
    }
    let mut command = Command::new(binary);
    command
        .args(args)
        .current_dir("/")
        .env_clear()
        .env("HOME", "/nonexistent")
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(target_os = "linux")]
    {
        let daemon_pid = std::process::id();
        command.process_group(0);
        // Install parent-death handling before exec so a host crash closes the foreground tunnel.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != daemon_pid as libc::pid_t {
                    return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                }
                Ok(())
            });
        }
    }
    let child = command
        .spawn()
        .map_err(|_| failure("Could not start the configured tunnel executable."))?;
    let running = child.id();
    Ok(ManagedChild { running, child })
}
