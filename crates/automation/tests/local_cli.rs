#![cfg(unix)]

use pilsner_automation::local_cli::LocalCli;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
    time::Duration,
};
use tempfile::TempDir;

fn fixture(root: &TempDir, timeout: Duration) -> anyhow::Result<LocalCli> {
    let path = root.path().join("fixture");
    fs::write(
        &path,
        r#"#!/bin/sh
set -eu
test "$1" = --home
test "$3" = --json
test "$4" = --key
test "$5" = fixture-key
test "$6" = rpc
test "$8" = -
test "$#" = 8
test -z "$(printenv PILSNER_HOST)"
test -z "$(printenv PILSNER_PASSWORD)"
case "$7" in
    success) cat > "$2/input"; printf '{"accepted":true}\n'; exit;;
    failure) cat >&2; printf '"private contents"\n'; exit 1;;
    blocked-write) :;;
    blocked-read) cat >/dev/null;;
    blocked-exit) cat >/dev/null; exec 1>&-;;
    *) exit 2;;
esac
printf '%s\n' "$$" > "$2/pid"
exec sleep 30
"#,
    )?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    LocalCli::new(path, root.path(), timeout)
}

#[tokio::test]
async fn private_parameters_cross_stdin_and_errors_hide_contents() -> anyhow::Result<()> {
    let root = TempDir::new()?;
    let cli = fixture(&root, Duration::from_secs(5))?;
    let args = json!({"text": "private contents\n".repeat(16_384)});
    assert_eq!(
        cli.request_private("success", &args, "fixture-key").await?,
        json!({"accepted":true})
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(root.path().join("input"))?)?,
        args
    );
    let err = cli
        .request_private("failure", &args, "fixture-key")
        .await
        .unwrap_err();
    assert!(err.to_string().starts_with("local Pilsner command failed"));
    assert!(!format!("{err:?}").contains("private contents"));
    Ok(())
}

async fn check_timeout(method: &str) -> anyhow::Result<()> {
    let root = TempDir::new()?;
    let cli = fixture(&root, Duration::from_secs(2))?;
    let args = json!({"text": "padding".repeat(128 * 1024)});
    let err = cli
        .request_private(method, &args, "fixture-key")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "local Pilsner command timed out");
    let pid = fs::read_to_string(root.path().join("pid"))?;
    assert!(
        !Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()?
            .success(),
        "child still exists after {method} timed out"
    );
    Ok(())
}

#[tokio::test]
async fn private_deadline_kills_and_reaps_child_during_pipe_io_and_exit() -> anyhow::Result<()> {
    tokio::try_join!(
        check_timeout("blocked-write"),
        check_timeout("blocked-read"),
        check_timeout("blocked-exit"),
    )?;
    Ok(())
}
