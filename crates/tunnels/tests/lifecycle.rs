#![cfg(target_os = "linux")]

use pilsner_tunnels::{ScriptTarget, Stability, TunnelError, TunnelManager, TunnelStatus};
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

#[tokio::test]
async fn script_exposures_are_exact_and_separate_from_manual_tunnels() {
    let home = TempDir::new().unwrap();
    let tool = executable(
        &home,
        "script-quick-tunnel",
        r#"
test "$*" = 'tunnel --no-autoupdate --config /dev/null --url http://127.0.0.1:4207'
printf '%s\n' 'https://script-fixture.trycloudflare.com'
exec /bin/sleep 30
"#,
    );
    let mut ipv6 = profile("ipv6", "cloudflared", tool.clone(), 4207);
    ipv6["localHost"] = json!("::1");
    config(
        &home,
        true,
        json!([
            profile("first", "cloudflared", tool.clone(), 4207),
            profile("other", "cloudflared", tool, 4207),
            ipv6
        ]),
    );
    let manager = TunnelManager::load(home.path()).unwrap();
    assert!(manager.scripts_supported());
    let target = ScriptTarget {
        workspace: "w_fixture".into(),
        name: "web".into(),
        terminal: "terminal-original".into(),
        port: 4207,
    };
    let new_terminal = ScriptTarget {
        terminal: "terminal-replacement".into(),
        ..target.clone()
    };
    let wrong_port = ScriptTarget {
        port: 4210,
        ..target.clone()
    };
    let wrong_workspace = ScriptTarget {
        workspace: "w_other".into(),
        ..target.clone()
    };
    for (target, trusted, profile) in [
        (&target, false, "first"),
        (&target, true, "ipv6"),
        (&wrong_port, true, "first"),
        (&wrong_workspace, true, "first"),
    ] {
        assert!(matches!(
            manager.open_script(target, trusted, profile).await,
            Err(TunnelError::Denied)
        ));
    }

    manager.open("w_fixture", true, "first").await.unwrap();
    assert!(matches!(
        manager.open_script(&target, true, "first").await,
        Err(TunnelError::Busy)
    ));
    manager.close_script(&target, None).await;
    assert!(matches!(
        manager.status("w_fixture", "first").await,
        Some(TunnelStatus::Ready { .. })
    ));
    manager.close("w_fixture", "first").await.unwrap();

    let pending = manager.open_script(&target, true, "first").await.unwrap();
    assert!(manager.script(&target).await.is_none());
    pending.commit();
    let owned = manager.script(&target).await.unwrap();
    assert_eq!(owned.profile, "first");
    manager
        .open_script(&target, true, "first")
        .await
        .unwrap()
        .commit();
    assert_eq!(manager.script(&target).await.unwrap().id, owned.id);
    assert!(matches!(
        manager.open_script(&target, true, "other").await,
        Err(TunnelError::Busy)
    ));
    assert!(matches!(
        manager.open_script(&new_terminal, true, "other").await,
        Err(TunnelError::Busy)
    ));
    assert!(manager.status("w_fixture", "first").await.is_none());
    assert!(matches!(
        manager.close("w_fixture", "first").await,
        Err(TunnelError::Denied)
    ));
    manager.close_script(&target, Some("other")).await;
    manager.close_script(&new_terminal, None).await;
    assert_eq!(manager.script(&target).await.unwrap().id, owned.id);

    manager.close_script(&target, Some("first")).await;
    manager.close_script(&target, Some("first")).await;
    assert!(manager.script(&target).await.is_none());
    manager
        .open_script(&target, true, "other")
        .await
        .unwrap()
        .commit();
    let replacement = manager.script(&target).await.unwrap();
    assert_ne!(replacement.id, owned.id);
    assert_eq!(
        manager
            .script_binding(&target)
            .await
            .map(|binding| binding.0)
            .as_deref(),
        Some("other")
    );
    assert_eq!(
        manager
            .retain_scripts(&[new_terminal].into_iter().collect())
            .await,
        ["w_fixture".to_string()].into_iter().collect()
    );
    manager.close_workspace("w_fixture").await;
    assert!(manager.script(&target).await.is_none());
}

#[tokio::test]
async fn general_exposures_only_publish_committed_launches_and_close_exact_generations() {
    let home = TempDir::new().unwrap();
    let tool = executable(
        &home,
        "general-tunnel",
        r#"
test "$*" = 'tunnel --no-autoupdate --config /dev/null --url http://127.0.0.1:4207'
printf '%s\n' 'https://general-fixture.trycloudflare.com'
exec /bin/sleep 30
"#,
    );
    let mut multi = profile("multi", "cloudflared", tool.clone(), 4207);
    multi["workspaceIds"] = json!(["w_fixture", "w_other"]);
    config(
        &home,
        true,
        json!([profile("first", "cloudflared", tool, 4207), multi]),
    );
    let manager = TunnelManager::load(home.path()).unwrap();
    assert!(manager.exposure_scope("multi").is_none());
    let scope = manager.exposure_scope("first").unwrap();
    let mut wrong = scope.clone();
    wrong.port += 1;
    assert!(matches!(
        manager
            .reserve_exposure(&wrong, "wrong".into(), None, None, || true)
            .await,
        Err(TunnelError::Denied)
    ));
    assert!(matches!(
        manager
            .reserve_exposure(&scope, "denied".into(), None, None, || false)
            .await,
        Err(TunnelError::Denied)
    ));
    let mut observer = manager.observe_exposures();
    let new_manager = TunnelManager::load(home.path()).unwrap();
    assert!(!new_manager.owns_observer(&observer));

    let pending = manager
        .reserve_exposure(&scope, "dropped".into(), None, None, || true)
        .await
        .unwrap();
    assert!(manager.exposures().await.is_empty());
    drop(pending);
    assert!(
        timeout(Duration::from_millis(50), observer.recv())
            .await
            .is_err()
    );

    let pending = manager
        .reserve_exposure(&scope, "first".into(), Some("Preview".into()), None, || {
            true
        })
        .await
        .unwrap();
    assert_eq!(pending.exposure().status, TunnelStatus::Connecting);
    pending.commit();
    let connecting = timeout(Duration::from_secs(5), observer.recv())
        .await
        .unwrap()
        .unwrap();
    let ready = timeout(Duration::from_secs(5), observer.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(connecting.status, TunnelStatus::Connecting);
    assert!(matches!(ready.status, TunnelStatus::Ready { .. }));
    assert_eq!(ready.id, connecting.id);
    assert_eq!(ready.label.as_deref(), Some("Preview"));
    assert!(ready.revision > connecting.revision);
    assert!(matches!(
        manager.open("w_fixture", true, "first").await,
        Err(TunnelError::Busy)
    ));
    assert!(matches!(
        manager.close("w_fixture", "first").await,
        Err(TunnelError::Denied)
    ));
    assert!(matches!(
        manager.close_exposure(&ready, || false).await,
        Err(TunnelError::Denied)
    ));
    assert!(manager.close_exposure(&ready, || true).await.unwrap());
    let closed = timeout(Duration::from_secs(5), observer.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (closed.id.as_str(), closed.status),
        ("first", TunnelStatus::Closed)
    );

    manager
        .reserve_exposure(&scope, "replacement".into(), None, None, || true)
        .await
        .unwrap()
        .commit();
    assert!(
        !manager
            .close_exposure(&ready, || panic!("stale identity must not authorize"))
            .await
            .unwrap()
    );
    assert_eq!(manager.exposures().await[0].id, "replacement");
    manager.close_workspace("w_fixture").await;
    assert!(manager.exposures().await.is_empty());
}
