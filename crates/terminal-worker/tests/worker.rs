#![cfg(unix)]

use pilsner_terminal::{CreateTerminal, TerminalClient, WorkerDescriptor};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

#[tokio::test]
async fn a_worker_keeps_the_pty_across_disconnection_and_replays_the_same_cut() {
    let home = tempfile::tempdir().unwrap();
    let record = home.path().join("terminal-worker").join("worker.json");
    let mut worker = Command::new(env!("CARGO_BIN_EXE_pilsner-terminal-worker"))
        .arg("--record")
        .arg(&record)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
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
    let terminal = first.create(CreateTerminal {
        cwd: home.path().into(),
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), "stty -echo; printf 'READY\\n'; while IFS= read -r input; do printf 'PTY-OUTPUT:%s\\n' \"$input\"; done".into()],
        env: BTreeMap::new(),
        rows: 5,
        cols: 40,
    }).await.unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            let replay = first.replay(&terminal.id).await.unwrap();
            if String::from_utf8_lossy(&replay.ansi).contains("READY") {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    drop(first);

    let second = TerminalClient::connect(descriptor).await.unwrap();
    assert_eq!(second.list().await.unwrap()[0].pid, terminal.pid);
    second.resize(&terminal.id, 6, 32).await.unwrap();
    let (cut, mut live) = second.observe(&terminal.id).await.unwrap();
    assert_eq!((cut.rows, cut.cols), (6, 32));
    assert!(String::from_utf8_lossy(&cut.ansi).contains("READY"));
    second
        .input(&terminal.id, b"round-trip\n".to_vec())
        .await
        .unwrap();
    let streamed = timeout(Duration::from_secs(3), async {
        let mut bytes = Vec::new();
        let mut revision = cut.revision;
        loop {
            let event = live.recv().await.unwrap();
            assert!(event.revision > revision);
            revision = event.revision;
            bytes.extend(event.bytes);
            if String::from_utf8_lossy(&bytes).contains("PTY-OUTPUT:round-trip") {
                break;
            }
        }
        revision
    })
    .await
    .unwrap();
    let replay = second.replay(&terminal.id).await.unwrap();
    assert!(replay.revision >= streamed);
    assert!(String::from_utf8_lossy(&replay.ansi).contains("PTY-OUTPUT:round-trip"));
    second.close(&terminal.id).await.unwrap();
    assert!(second.list().await.unwrap().is_empty());
    worker.kill().await.unwrap();
}

#[tokio::test]
async fn a_local_socket_connection_cannot_issue_a_request_without_hello() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let home = tempfile::tempdir().unwrap();
    let record = home.path().join("terminal-worker").join("worker.json");
    let mut worker = Command::new(env!("CARGO_BIN_EXE_pilsner-terminal-worker"))
        .arg("--record")
        .arg(&record)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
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
    let mut conn = tokio::net::UnixStream::connect(&descriptor.endpoint)
        .await
        .unwrap();
    let body = br#"{"version":1,"token":"wrong-token"}"#;
    conn.write_u32(body.len() as u32).await.unwrap();
    conn.write_all(body).await.unwrap();
    let read = timeout(Duration::from_secs(2), conn.read_u32())
        .await
        .unwrap();
    assert!(read.is_err());
    assert!(
        TerminalClient::connect(descriptor)
            .await
            .unwrap()
            .list()
            .await
            .unwrap()
            .is_empty()
    );
    worker.kill().await.unwrap();
}

#[tokio::test]
async fn ensure_launches_and_reuses_one_detached_worker() {
    let home = tempfile::tempdir().unwrap();
    let record = home.path().join("terminal-worker").join("worker.json");
    let executable = std::path::Path::new(env!("CARGO_BIN_EXE_pilsner-terminal-worker"));
    let first = TerminalClient::ensure(&record, executable).await.unwrap();
    let worker = WorkerDescriptor::read(&record).unwrap();
    let _worker_guard = WorkerGuard(worker.pid);
    assert!(first.list().await.unwrap().is_empty());
    drop(first);
    let second = TerminalClient::ensure(&record, executable).await.unwrap();
    assert_eq!(worker.pid, WorkerDescriptor::read(&record).unwrap().pid);
    assert!(second.list().await.unwrap().is_empty());
}

struct WorkerGuard(u32);
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &self.0.to_string()])
            .status();
    }
}
