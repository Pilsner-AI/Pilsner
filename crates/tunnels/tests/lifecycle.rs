#![cfg(target_os = "linux")]

use pilsner_tunnels::{Stability, TunnelError, TunnelManager, TunnelStatus};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

fn executable(home: &TempDir, name: &str, body: &str) -> PathBuf {
    let path = home.path().join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn profile(id: &str, provider: &str, binary: PathBuf, local_port: u16) -> Value {
    json!({
        "id": id, "provider": provider, "binary": binary, "workspaceIds": ["w_fixture"],
        "localHost": "127.0.0.1", "localPort": local_port,
    })
}

fn config(home: &TempDir, enabled: bool, profiles: Value) {
    let data = home.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("tunnel-profiles.json"),
        json!({"version":1,"enabled":enabled,"profiles":profiles}).to_string(),
    )
    .unwrap();
}

async fn stopped(manager: &TunnelManager, profile: &str) {
    timeout(Duration::from_secs(5), async {
        loop {
            if manager.status("w_fixture", profile).await == Some(TunnelStatus::Closed) {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quick_tunnel_requires_opt_in_and_trust_and_closes_foreground_process() {
    let home = TempDir::new().unwrap();
    let disabled = TunnelManager::load(home.path()).unwrap();
    assert!(matches!(
        disabled.open("w_fixture", true, "quick").await,
        Err(TunnelError::Denied)
    ));

    let history = home.path().join("history");
    let marker = home.path().join("terminated");
    let binary = executable(
        &home,
        "fake-cloudflared",
        &format!(
            r#"
test "$1" = tunnel
test "$2" = --no-autoupdate
test "$3" = --config
test "$4" = /dev/null
test "$5" = --url
test "$6" = http://127.0.0.1:3001
test "$HOME" = /nonexistent
printf '%s\n' "$$" > '{}'
# Block in the shell itself. A foreground sleep can defer its TERM trap
# until the same one-second deadline the process manager uses for SIGKILL.
/usr/bin/mkfifo "$0.wait"
exec 3<>"$0.wait"
exec 4>"{}"
trap 'printf stopped >&4; exit 0' TERM
printf '%s\n' 'https://api.trycloudflare.com https://ignored.trycloudflare.com.evil.test'
printf '%s\n' 'fixture tunnel: https://first.trycloudflare.com'
read -r line <&3
"#,
            history.display(),
            marker.display()
        ),
    );
    let quick = profile("quick", "cloudflared", binary, 3001);
    config(&home, false, json!([quick]));
    assert!(
        TunnelManager::load(home.path())
            .unwrap()
            .list("w_fixture", true)
            .is_empty()
    );
    config(&home, true, json!([quick]));
    let manager = TunnelManager::load(home.path()).unwrap();
    assert!(manager.list("w_fixture", false).is_empty());
    assert!(manager.list("w_other", true).is_empty());
    assert_eq!(manager.list("w_fixture", true).len(), 1);
    for (workspace, trusted) in [("w_fixture", false), ("w_other", true)] {
        assert!(matches!(
            manager.open(workspace, trusted, "quick").await,
            Err(TunnelError::Denied)
        ));
    }
    assert!(!history.exists());
    let ready = timeout(
        Duration::from_secs(5),
        manager.open("w_fixture", true, "quick"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        ready,
        TunnelStatus::Ready {
            url: "https://first.trycloudflare.com".into(),
            stability: Stability::Ephemeral
        }
    );
    assert!(matches!(
        manager.open("w_fixture", true, "quick").await,
        Err(TunnelError::Busy)
    ));
    assert!(manager.status("w_other", "quick").await.is_none());
    assert!(matches!(
        manager.close("w_other", "quick").await,
        Err(TunnelError::Denied)
    ));
    let pid = fs::read_to_string(&history)
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    manager.close_workspace("w_fixture").await;
    stopped(&manager, "quick").await;
    assert_eq!(fs::read_to_string(marker).unwrap(), "stopped");
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tailscale_reserves_ports_and_never_starts_on_invalid_status() {
    let home = TempDir::new().unwrap();
    let fixture_state = home.path().join("state");
    let log = home.path().join("calls");
    fs::write(&fixture_state, r#"{"TCP":{"443":{"HTTPS":true}}}"#).unwrap();
    let binary = executable(
        &home,
        "fake-tailscale",
        &format!(
            r#"
printf '%s\n' "$*" >> '{}'
case "$*" in
  'status --json')
    printf '%s\n' '{{"BackendState":"Running","Self":{{"DNSName":"test.node.ts.net.","Capabilities":["https://tailscale.com/cap/funnel-v1"]}}}}'
    ;;
  'funnel status --json')
    /bin/cat '{}'
    ;;
  'funnel --https=8443 http://127.0.0.1:2001'|'funnel --https=10000 http://[::1]:2002')
    trap 'exit 0' TERM
    printf 'Available on the '
    printf 'internet:\n'
    while :; do /bin/sleep 1; done
    ;;
  *)
    exit 4
    ;;
esac
"#,
            log.display(),
            fixture_state.display()
        ),
    );
    let mut second = profile("second", "tailscale-funnel", binary.clone(), 2002);
    second["localHost"] = json!("::1");
    config(
        &home,
        true,
        json!([profile("first", "tailscale-funnel", binary, 2001), second]),
    );
    let manager = TunnelManager::load(home.path()).unwrap();
    let first = timeout(
        Duration::from_secs(5),
        manager.open("w_fixture", true, "first"),
    )
    .await
    .unwrap()
    .unwrap();
    let second = timeout(
        Duration::from_secs(5),
        manager.open("w_fixture", true, "second"),
    )
    .await
    .unwrap()
    .unwrap();
    for (state, port) in [(first, 8443), (second, 10000)] {
        assert_eq!(
            state,
            TunnelStatus::Ready {
                url: format!("https://test.node.ts.net:{port}"),
                stability: Stability::Stable
            }
        );
    }
    manager.close("w_fixture", "first").await.unwrap();
    assert!(matches!(
        manager.status("w_fixture", "second").await,
        Some(TunnelStatus::Ready { .. })
    ));
    manager.close_workspace("w_fixture").await;
    let prior = fs::read_to_string(&log).unwrap();
    fs::write(&fixture_state, r#"{"TCP":["unknown"]}"#).unwrap();
    assert!(
        manager
            .open("w_fixture", true, "first")
            .await
            .unwrap_err()
            .to_string()
            .contains("valid Funnel configuration")
    );
    let calls = fs::read_to_string(&log).unwrap();
    assert_eq!(
        calls.strip_prefix(&prior).unwrap(),
        "status --json\nfunnel status --json\n"
    );
    assert!(!calls.contains("--bg"));
    assert!(!calls.contains("reset"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_open_kills_pending_child_and_exec_failures_do_not_expose_output() {
    let home = TempDir::new().unwrap();
    let marker = home.path().join("pending");
    let pending = executable(
        &home,
        "pending",
        &format!(
            r#"
printf '%s\n' "$$" > '{}'
while :; do /bin/sleep 1; done
"#,
            marker.display()
        ),
    );
    let broken = executable(
        &home,
        "broken",
        "printf '%s\\n' 'sensitive fixture output' >&2\nexit 7\n",
    );
    let mut invalid = profile("invalid", "cloudflared", pending.clone(), 443);
    invalid["localHost"] = json!("192.0.2.5");
    config(&home, true, json!([invalid]));
    assert!(matches!(
        TunnelManager::load(home.path()),
        Err(TunnelError::Config)
    ));
    config(
        &home,
        true,
        json!([
            profile("pending", "cloudflared", pending, 9000),
            profile("broken", "cloudflared", broken, 9001),
        ]),
    );
    let manager = std::sync::Arc::new(TunnelManager::load(home.path()).unwrap());
    let captured = manager.clone();
    let starting = tokio::spawn(async move { captured.open("w_fixture", true, "pending").await });
    let pid = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(pid) = fs::read_to_string(&marker)
                .ok()
                .filter(|text| text.ends_with('\n'))
                .and_then(|text| text.trim().parse::<i32>().ok())
            {
                break pid;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    starting.abort();
    stopped(&manager, "pending").await;
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
    let error = manager
        .open("w_fixture", true, "broken")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("exited before"));
    assert!(!error.contains("sensitive fixture output"));
}
