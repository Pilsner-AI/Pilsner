//! A local, ticket-only stdio bridge for the packaged desktop main process.
use crate::daemon_lifecycle::{Ready, desktop_managed_start, desktop_reattach_pid, desktop_start};
use anyhow::{Result, anyhow, ensure};
use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::timeout;

const MAX_LINE: u64 = 1024;
const MAX_ID: u64 = (1 << 53) - 1;
const TICKET_LIMIT: Duration = Duration::from_secs(1);

#[derive(Args)]
pub(super) struct Options {
    #[arg(long)]
    listen: Option<SocketAddr>,
    #[arg(long, value_name = "PATH")]
    managed_deployment: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Ticket { id: u64 },
}

pub(super) async fn execute(home: &Path, host: Option<&str>, options: Options) -> Result<()> {
    ensure!(
        host.is_none(),
        "Desktop bridge requires a local Pilsner home"
    );
    ensure!(
        stdio_is_piped(),
        "Desktop bridge requires piped stdin and stdout"
    );
    #[cfg(unix)]
    isolate_desktop_descriptors()?;

    let (ready, started, managed_child) = if let Some(deployment) = options.managed_deployment {
        let (ready, child) = desktop_managed_start(home, options.listen, &deployment).await?;
        (ready, true, Some(child))
    } else {
        let (ready, started) = desktop_start(home, options.listen).await?;
        (ready, started, None)
    };
    ensure!(
        supports_tickets(&ready),
        "The daemon does not support locally authenticated desktop tickets"
    );
    let server = &ready.endpoint.server_id;
    // Pilsner gives each home an srv_ UUID; never forward arbitrary hello text.
    ensure!(
        server
            .strip_prefix("srv_")
            .is_some_and(|id| id.len() == 32 && uuid::Uuid::parse_str(id).is_ok()),
        "Invalid desktop daemon identity"
    );
    ensure!(ready.still_current(home), "Desktop daemon identity changed");
    send(json!({
        "type":"ready","serverId":server,"listen":ready.endpoint.listen,
        "pid":ready.endpoint.pid,"started":started,
    }))?;
    let mut bridge = Bridge {
        server: server.clone(),
        advertised: ready.endpoint.listen.parse()?,
        ready: Some(ready),
        managed_child,
    };
    let stdin = io::stdin();
    let mut input = stdin.lock();
    while let Some(id) = ticket_id(&mut input)? {
        send(bridge.ticket(home, id).await)?;
    }
    if let Some(mut child) = bridge.managed_child {
        if !matches!(child.try_wait(), Ok(None)) {
            return Ok(());
        }
        if let Some(mut ready) = desktop_reattach_pid(home, &bridge.server, child.id()).await {
            let _ = timeout(TICKET_LIMIT, ready.client.request("daemon.stop", json!({}))).await;
            let _ = timeout(Duration::from_secs(10), child.wait()).await;
        }
    } else if let Some(ready) = bridge.ready {
        let _ = ready.client.close().await;
    }
    Ok(())
}

struct Bridge {
    server: String,
    advertised: SocketAddr,
    ready: Option<Ready>,
    managed_child: Option<tokio::process::Child>,
}

fn supports_tickets(ready: &Ready) -> bool {
    ready.client.info["features"]["pilsnerDesktopTickets"] == true
        && ready.client.info["localCredentialAuth"] == true
}

impl Bridge {
    async fn ticket(&mut self, home: &Path, id: u64) -> Value {
        let error = || json!({"type":"error","id":id});
        let managed = self.managed_child.is_some();
        let pid = if let Some(child) = &mut self.managed_child {
            if !matches!(child.try_wait(), Ok(None)) {
                self.ready = None;
                return error();
            }
            let Some(pid) = child.id() else {
                return error();
            };
            Some(pid)
        } else {
            None
        };
        if let Some(ready) = &mut self.ready
            && let Some(reply) = issue(ready, home, id, managed).await
        {
            return reply;
        }
        self.ready = None;
        let Some(mut ready) = desktop_reattach_pid(home, &self.server, pid)
            .await
            .filter(|ready| {
                supports_tickets(ready)
                    && (!managed || ready.client.info["pilsnerManagedLocal"] == true)
            })
        else {
            return error();
        };
        let Ok(listen) = ready.endpoint.listen.parse::<SocketAddr>() else {
            return error();
        };
        if listen != self.advertised {
            if managed {
                return error();
            }
            // The renderer must select the new endpoint before a ticket is issued.
            let reply = json!({"type":"endpoint","id":id,"serverId":self.server,
                "listen":ready.endpoint.listen,"pid":ready.endpoint.pid});
            self.advertised = listen;
            self.ready = Some(ready);
            return reply;
        }
        match issue(&mut ready, home, id, managed).await {
            Some(reply) => {
                self.ready = Some(ready);
                reply
            }
            None => error(),
        }
    }
}

/// A lost socket or a replaced endpoint gets one fresh verification attempt.
async fn issue(ready: &mut Ready, home: &Path, id: u64, managed: bool) -> Option<Value> {
    if !ready.still_current(home) || managed && ready.client.info["pilsnerManagedLocal"] != true {
        return None;
    }
    let reply = timeout(
        TICKET_LIMIT,
        ready.client.request(
            "desktop.ticket",
            if managed {
                json!({"managedOnly":true})
            } else {
                json!({})
            },
        ),
    )
    .await
    .ok()?
    .ok()?;
    if !ready.still_current(home) {
        return None;
    }
    Some(
        match reply["ticket"]
            .as_str()
            .filter(|ticket| valid_ticket(ticket))
        {
            Some(ticket) => json!({"type":"ticket","id":id,"ticket":ticket}),
            None => json!({"type":"error","id":id}),
        },
    )
}

fn ticket_id(input: &mut impl BufRead) -> Result<Option<u64>> {
    let mut line = Vec::new();
    let n = input
        .take(MAX_LINE + 1)
        .read_until(b'\n', &mut line)
        .map_err(|_| anyhow!("Could not read desktop bridge input"))?;
    if n == 0 {
        return Ok(None);
    }
    ensure!(
        n as u64 <= MAX_LINE && line.ends_with(b"\n"),
        "Invalid desktop bridge input"
    );
    let Request::Ticket { id } =
        serde_json::from_slice(&line).map_err(|_| anyhow!("Invalid desktop bridge request"))?;
    ensure!(
        (1..=MAX_ID).contains(&id),
        "Invalid desktop bridge request ID"
    );
    Ok(Some(id))
}

fn valid_ticket(value: &str) -> bool {
    value.strip_prefix("pdt1_").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn send(frame: Value) -> Result<()> {
    let mut output = io::stdout().lock();
    writeln!(&mut output, "{frame}")
        .and_then(|()| output.flush())
        .map_err(|_| anyhow!("Could not write desktop bridge output"))
}

// Electron can pass open Chromium sockets beyond stdin/out/err to the
// bridge. The long-lived host and its children must not keep them open.
#[cfg(unix)]
fn isolate_desktop_descriptors() -> Result<()> {
    let descriptors = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    for entry in std::fs::read_dir(descriptors)? {
        let Ok(fd) = entry?.file_name().to_string_lossy().parse::<libc::c_int>() else {
            continue;
        };
        if fd < 3 {
            continue;
        }
        // SAFETY: F_SETFD takes an integer and changes only the exec flag.
        // A runtime thread may have closed the descriptor during enumeration.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::EBADF) {
                return Err(err.into());
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn stdio_is_piped() -> bool {
    use std::{
        fs::File,
        os::{
            fd::{AsFd, BorrowedFd},
            unix::{fs::FileTypeExt, net::UnixStream},
        },
    };
    fn piped(fd: BorrowedFd<'_>) -> io::Result<bool> {
        let owned = fd.try_clone_to_owned()?;
        let kind = File::from(owned.try_clone()?).metadata()?.file_type();
        // Node uses local socket pairs for its spawn() pipe streams on Unix.
        Ok(kind.is_fifo() || (kind.is_socket() && UnixStream::from(owned).peer_addr().is_ok()))
    }
    piped(io::stdin().as_fd()).unwrap_or(false) && piped(io::stdout().as_fd()).unwrap_or(false)
}

#[cfg(windows)]
fn stdio_is_piped() -> bool {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileType(handle: RawHandle) -> u32;
    }
    // Both handles are borrowed from standard streams for this check.
    unsafe {
        GetFileType(io::stdin().as_raw_handle()) == 3
            && GetFileType(io::stdout().as_raw_handle()) == 3
    }
}

#[cfg(not(any(unix, windows)))]
fn stdio_is_piped() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_accepts_only_bounded_correlated_ticket_lines() -> Result<()> {
        assert_eq!(ticket_id(&mut &b""[..])?, None);
        assert_eq!(
            ticket_id(&mut &b"{\"type\":\"ticket\",\"id\":3}\n"[..])?,
            Some(3)
        );
        for bad in [
            "{\"type\":\"ticket\",\"id\":0}\n",
            "{\"type\":\"ticket\",\"id\":9007199254740992}\n",
            "{\"type\":\"ticket\",\"id\":1.0}\n",
            "{\"type\":\"ticket\",\"id\":1}",
            "{\"type\":\"status\",\"id\":1}\n",
            "{\"type\":\"ticket\",\"id\":1,\"args\":{}}\n",
            &format!("{:1024}\n", " "),
        ] {
            assert!(ticket_id(&mut bad.as_bytes()).is_err());
        }
        Ok(())
    }

    #[test]
    fn reply_parser_will_not_relay_local_credentials_or_bad_tickets() {
        assert!(valid_ticket(&format!("pdt1_{}", "a0b9".repeat(16))));
        for value in [
            "0".repeat(64),
            format!("pdt1_{}", "ABCD".repeat(16)),
            format!("pdt1_{}", "a".repeat(65)),
        ] {
            assert!(!valid_ticket(&value));
        }
    }
}
