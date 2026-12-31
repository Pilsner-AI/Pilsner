#![cfg(unix)]

use pilsner_terminal::{
    CreateTerminal, ScriptInfo, ScriptRunResult, ScriptUnavailableReason, TerminalClient,
    TerminalError, WorkerDescriptor, serve_worker,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};

fn options(cwd: &Path, command: &str) -> CreateTerminal {
    CreateTerminal {
        default_colors: None,
        cwd: cwd.to_owned(),
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), command.into()],
        env: BTreeMap::new(),
        rows: 24,
        cols: 80,
    }
}

async fn wait_for_output(client: &TerminalClient, terminal: &str, token: &str) {
    timeout(Duration::from_secs(5), async {
        loop {
            let replay = client.replay(terminal).await.unwrap();
            if String::from_utf8_lossy(&replay.ansi).contains(token) {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
}

async fn wait_for_exit(client: &TerminalClient, workspace: &str) -> ScriptInfo {
    timeout(Duration::from_secs(5), async {
        loop {
            let entry = client.list_scripts(workspace).await.unwrap().remove(0);
            if !entry.running {
                break entry;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn real_worker_reconciles_workspace_scripts_and_replays_after_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("worker/descriptor.json");
    let (stop, wait) = oneshot::channel();
    let worker = tokio::spawn({
        let record = record.clone();
        async move {
            serve_worker(&record, async {
                let _ = wait.await;
            })
            .await
            .unwrap();
        }
    });
    let descriptor = timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(descriptor) = WorkerDescriptor::read(&record) {
                break descriptor;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let first = TerminalClient::connect(descriptor.clone()).await.unwrap();
    assert!(matches!(
        first.list_scripts("").await,
        Err(TerminalError::ScriptRegistration)
    ));
    let x = options(
        dir.path(),
        "trap '' HUP; printf 'workspace-a-ready\\n'; exec sleep 30",
    );
    let (left, right) = tokio::join!(
        first.start_script("workspace-a", "web", Some(3000), x.clone()),
        first.start_script("workspace-a", "web", Some(3000), x),
    );
    let started = match (left, right) {
        (Ok(started), Err(TerminalError::ScriptAlreadyRunning(name)))
        | (Err(TerminalError::ScriptAlreadyRunning(name)), Ok(started)) => {
            assert_eq!(name, "web");
            started
        }
        other => panic!("expected one start and one duplicate: {other:?}"),
    };
    assert_eq!(started.port, Some(3000));
    let other = first
        .start_script(
            "workspace-b",
            "web",
            None,
            options(dir.path(), "printf 'workspace-b-ready\\n'; exec sleep 30"),
        )
        .await
        .unwrap();
    assert_ne!(started.terminal_id, other.terminal_id);
    assert_eq!(first.list().await.unwrap().len(), 2);
    wait_for_output(&first, &started.terminal_id, "workspace-a-ready").await;
    drop(first);

    let second = TerminalClient::connect(descriptor).await.unwrap();
    let inventory = second.script_inventory().await.unwrap();
    assert_eq!(
        inventory.keys().map(String::as_str).collect::<Vec<_>>(),
        ["workspace-a", "workspace-b"]
    );
    assert_eq!(inventory["workspace-a"], vec![started.clone()]);
    assert_eq!(inventory["workspace-b"], vec![other.clone()]);
    assert_eq!(
        second.list_scripts("workspace-a").await.unwrap(),
        vec![started.clone()]
    );
    assert_eq!(
        second.list_scripts("workspace-b").await.unwrap(),
        vec![other.clone()]
    );
    second.stop_script("workspace-a", "web").await.unwrap();
    second.stop_script("workspace-a", "web").await.unwrap();
    let stopped = wait_for_exit(&second, "workspace-a").await;
    assert_eq!(stopped.terminal_id, started.terminal_id);
    assert!(stopped.exit_code.is_some());
    assert!(second.list_scripts("workspace-b").await.unwrap()[0].running);
    wait_for_output(&second, &stopped.terminal_id, "workspace-a-ready").await;

    let replacement = second
        .start_script(
            "workspace-a",
            "web",
            None,
            options(dir.path(), "printf 'done\\n'; exit 7"),
        )
        .await
        .unwrap();
    let exited = wait_for_exit(&second, "workspace-a").await;
    assert_eq!(replacement.terminal_id, exited.terminal_id);
    assert_eq!(exited.exit_code, Some(7));
    let inventory = second.script_inventory().await.unwrap();
    assert_eq!(inventory["workspace-a"], vec![exited.clone()]);
    assert!(inventory["workspace-b"][0].running);
    wait_for_output(&second, &exited.terminal_id, "done").await;
    assert!(second.replay(&stopped.terminal_id).await.is_err());
    assert!(matches!(
        second.stop_script("not-our-workspace", "web").await,
        Err(TerminalError::ScriptNotFound(_))
    ));
    second.close(&other.terminal_id).await.unwrap();
    assert!(second.list_scripts("workspace-b").await.unwrap().is_empty());
    assert!(
        !second
            .script_inventory()
            .await
            .unwrap()
            .contains_key("workspace-b")
    );
    stop.send(()).unwrap();
    timeout(Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn exact_wait_distinguishes_exit_signal_timeout_and_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("worker.json");
    let (stop, wait) = oneshot::channel();
    let worker = tokio::spawn({
        let record = record.clone();
        async move {
            serve_worker(&record, async {
                let _ = wait.await;
            })
            .await
            .unwrap();
        }
    });
    let descriptor = timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(descriptor) = WorkerDescriptor::read(&record) {
                break descriptor;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let first = TerminalClient::connect(descriptor.clone()).await.unwrap();
    let command = options(
        dir.path(),
        "while [ ! -f finish ]; do sleep 0.05; done; exit 23",
    );
    let run = first
        .start_script_keyed("workspace", "job", None, command.clone(), Some("first"))
        .await
        .unwrap();
    assert_eq!(
        first
            .wait_script("workspace", "job", &run.terminal_id, 0)
            .await
            .unwrap(),
        ScriptRunResult::Pending
    );
    assert_eq!(
        first
            .wait_script("workspace", "job", &run.terminal_id, 20)
            .await
            .unwrap(),
        ScriptRunResult::Timeout
    );
    let missing = ScriptRunResult::Unavailable {
        reason: ScriptUnavailableReason::NotFound,
    };
    assert_eq!(
        first
            .wait_script("other", "job", &run.terminal_id, 0)
            .await
            .unwrap(),
        missing
    );
    assert_eq!(
        first
            .wait_script("workspace", "other", &run.terminal_id, 0)
            .await
            .unwrap(),
        missing
    );
    drop(first);
    let reconnected = TerminalClient::connect(descriptor).await.unwrap();
    std::fs::write(dir.path().join("finish"), "").unwrap();
    assert_eq!(
        reconnected
            .wait_script("workspace", "job", &run.terminal_id, 2000)
            .await
            .unwrap(),
        ScriptRunResult::Exited { exit_code: 23 }
    );
    let replay = reconnected
        .start_script_keyed("workspace", "job", None, command.clone(), Some("first"))
        .await
        .unwrap();
    assert_eq!(replay.terminal_id, run.terminal_id);

    let signaled = reconnected
        .start_script_keyed(
            "workspace",
            "job",
            None,
            options(dir.path(), "kill -TERM $$"),
            Some("second"),
        )
        .await
        .unwrap();
    assert_ne!(signaled.terminal_id, run.terminal_id);
    assert!(
        matches!(reconnected.wait_script("workspace", "job", &signaled.terminal_id, 2000).await.unwrap(),
        ScriptRunResult::Signaled { signal } if !signal.is_empty())
    );
    assert_eq!(
        reconnected
            .wait_script("workspace", "job", &run.terminal_id, 0)
            .await
            .unwrap(),
        missing
    );
    let replay = reconnected
        .start_script_keyed("workspace", "job", None, command, Some("first"))
        .await
        .unwrap();
    assert_eq!(replay.terminal_id, run.terminal_id);
    assert_eq!(reconnected.list().await.unwrap().len(), 1);
    assert_eq!(
        reconnected.list_scripts("workspace").await.unwrap()[0].terminal_id,
        signaled.terminal_id
    );
    stop.send(()).unwrap();
    worker.await.unwrap();
}
