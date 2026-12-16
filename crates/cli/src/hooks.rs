//! Translate provider hook events into the terminal worker's local activity signal.
use serde::Serialize;
use std::time::Duration;

struct Target {
    terminal_id: String,
    token: String,
    url: String,
}

impl Target {
    fn from_env() -> Option<Self> {
        let terminal_id = std::env::var("PILSNER_TERMINAL_ID").ok()?;
        let token = std::env::var("PILSNER_ACTIVITY_TOKEN").ok()?;
        let url = std::env::var("PILSNER_TERMINAL_ACTIVITY_URL").ok()?;

        if uuid::Uuid::parse_str(&terminal_id)
            .ok()?
            .hyphenated()
            .to_string()
            != terminal_id
            || token.len() != 32
            || !token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !worker_url(&url)
        {
            return None;
        }
        Some(Self {
            terminal_id,
            token,
            url,
        })
    }
}

fn worker_url(url: &str) -> bool {
    // The worker binds IPv4 localhost and publishes this exact authority and path.
    let Some(port) = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.strip_suffix("/api/terminal-activity"))
    else {
        return false;
    };
    port.parse::<u16>()
        .is_ok_and(|parsed| parsed != 0 && parsed.to_string() == port)
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
enum Activity {
    Running,
    Idle,
    NeedsInput,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report<'a> {
    terminal_id: &'a str,
    token: &'a str,
    state: Activity,
}

fn activity(agent: &str, event: &str) -> Option<Activity> {
    use Activity::{Idle, NeedsInput, Running};
    match (agent.to_ascii_lowercase().as_str(), event) {
        ("claude" | "codex", "UserPromptSubmit") => Some(Running),
        ("claude" | "codex", "Stop") | ("claude", "StopFailure" | "SessionEnd") => Some(Idle),
        ("codex", "PreToolUse" | "PostToolUse") => Some(Running),
        ("codex", "PermissionRequest") => Some(NeedsInput),
        ("opencode", "session.status.busy" | "session.status.retry" | "permission.replied") => {
            Some(Running)
        }
        ("opencode", "session.status.idle") => Some(Idle),
        ("opencode", "permission.asked") => Some(NeedsInput),
        ("claude", "Notification") if idle_notification() => Some(NeedsInput),
        _ => None,
    }
}

#[cfg(unix)]
fn idle_notification() -> bool {
    use serde::Deserialize;
    use std::{io::IsTerminal, os::fd::AsRawFd, time::Instant};

    #[derive(Deserialize)]
    struct Notification {
        notification_type: String,
    }

    const LIMIT: usize = 64 * 1024;
    const READ_TIMEOUT: Duration = Duration::from_millis(100);
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return false;
    }
    let input = stdin.lock();
    let mut fd = libc::pollfd {
        fd: input.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // Use the unbuffered descriptor: a blocking stdin task could keep the CLI
    // alive after its deadline, and StdinLock can prefetch before the next poll.
    let deadline = Instant::now() + READ_TIMEOUT;
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        // SAFETY: fd is a valid initialized pollfd for stdin and remains owned by this call.
        let ready = unsafe { libc::poll(&mut fd, 1, remaining.as_millis().max(1) as i32) };
        if ready < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if ready <= 0 || fd.revents & (libc::POLLIN | libc::POLLHUP) == 0 {
            return false;
        }
        // SAFETY: chunk is writable for its length and stdin remains locked above.
        let n = unsafe { libc::read(fd.fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n == 0 {
            break;
        }
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        let n = n as usize;
        if bytes.len() + n > LIMIT {
            return false;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    serde_json::from_slice::<Notification>(&bytes)
        .is_ok_and(|payload| payload.notification_type == "idle_prompt")
}

#[cfg(not(unix))]
fn idle_notification() -> bool {
    // There is no cancellable stdin pipe reader in this build on this platform.
    false
}

pub(super) async fn execute(agent: &str, event: &str) {
    let Some(target) = Target::from_env() else {
        return;
    };
    let Some(state) = activity(agent, event) else {
        return;
    };
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_millis(500))
        .build()
    else {
        return;
    };
    let _ = client
        .post(&target.url)
        .json(&Report {
            terminal_id: &target.terminal_id,
            token: &target.token,
            state,
        })
        .send()
        .await;
}
