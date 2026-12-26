#![cfg(unix)]

use pilsner_terminal::{CreateTerminal, TerminalClient, WorkerDescriptor, serve_worker};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::oneshot,
    time::{sleep, timeout},
};

const DEADLINE: Duration = Duration::from_secs(15);

fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn options(cwd: &Path) -> CreateTerminal {
    CreateTerminal {
        default_colors: None,
        cwd: cwd.into(),
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), "trap '' HUP; exec sleep 60".into()],
        env: [("PATH".into(), "/usr/bin:/bin".into())].into(),
        rows: 24,
        cols: 80,
    }
}

#[cfg(target_os = "linux")]
fn birth(pid: u32) -> Option<String> {
    // A recycled PID is not the process the worker originally launched.
    let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => panic!("could not check child process identity: {error}"),
    };
    Some(
        stat.rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .nth(19)
            .unwrap()
            .into(),
    )
}

async fn send(socket: &mut UnixStream, frame: Value) {
    let bytes = serde_json::to_vec(&frame).unwrap();
    socket
        .write_u32(bytes.len().try_into().unwrap())
        .await
        .unwrap();
    socket.write_all(&bytes).await.unwrap();
}

async fn receive(socket: &mut UnixStream) -> Value {
    let size = socket.read_u32().await.unwrap() as usize;
    assert!(size < 4096);
    let mut body = vec![0; size];
    socket.read_exact(&mut body).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

async fn reject_unprepared_commit(endpoint: &str, record: &Path) {
    let registered: Value = serde_json::from_slice(&fs::read(record).unwrap()).unwrap();
    let mut socket = UnixStream::connect(endpoint).await.unwrap();
    send(
        &mut socket,
        json!({"version":1,"token":registered["token"],"terminal_drain_capability":true}),
    )
    .await;
    let auth = receive(&mut socket).await;
    assert_eq!(auth["type"], "authenticated");
    assert_eq!(auth["terminal_drain"], true);
    send(&mut socket, json!({"type":"commit_drain"})).await;
    assert_eq!(receive(&mut socket).await["type"], "error");
}

#[tokio::test]
async fn drain_freezes_launches_until_the_preparing_connection_commits_or_leaves() {
    let dir = private_dir();
    let record = dir.path().join("worker.json");
    let (stop, stopped) = oneshot::channel::<()>();
    let worker = tokio::spawn({
        let record = record.clone();
        async move {
            serve_worker(&record, async {
                let _ = stopped.await;
            })
            .await
        }
    });
    let descriptor = timeout(DEADLINE, async {
        loop {
            if let Ok(descriptor) = WorkerDescriptor::read(&record) {
                break descriptor;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker registration did not appear");
    let endpoint = descriptor.endpoint.clone();
    let first = TerminalClient::connect(descriptor.clone()).await.unwrap();
    let second = TerminalClient::connect(descriptor).await.unwrap();
    assert!(first.supports_drain() && second.supports_drain());
    assert!(first.matches_registration(&record));
    assert!(!first.matches_registration(&dir.path().join("missing.json")));
    let link = dir.path().join("linked.json");
    symlink(&record, &link).unwrap();
    assert!(!first.matches_registration(&link));

    let shell = first.create(options(dir.path())).await.unwrap();
    let script = first
        .start_script("workspace-a", "script", None, options(dir.path()))
        .await
        .unwrap();
    let ids = BTreeSet::from([shell.id.clone(), script.terminal_id.clone()]);
    let prepared = first.prepare_drain().await.unwrap();
    assert_eq!(
        prepared
            .terminals
            .iter()
            .map(|row| row.id.clone())
            .collect::<BTreeSet<_>>(),
        ids
    );
    assert!(prepared.terminals.iter().all(|row| row.exit_code.is_none()));
    assert_eq!(prepared.scripts.len(), 1);
    assert_eq!(
        prepared.scripts["workspace-a"],
        std::slice::from_ref(&script)
    );

    assert!(first.create(options(dir.path())).await.is_err());
    assert!(second.create(options(dir.path())).await.is_err());
    assert!(
        second
            .create_bound(options(dir.path()), "workspace-a", None)
            .await
            .is_err()
    );
    assert!(
        second
            .start_script("workspace-b", "new-script", None, options(dir.path()))
            .await
            .is_err()
    );
    assert!(second.prepare_drain().await.is_err());
    timeout(DEADLINE, reject_unprepared_commit(&endpoint, &record))
        .await
        .expect("foreign commit did not return a refusal");
    assert_eq!(
        second
            .list()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect::<BTreeSet<_>>(),
        ids
    );

    drop(prepared);
    let after_drop = timeout(DEADLINE, async {
        loop {
            if let Ok(row) = second
                .create_bound(options(dir.path()), "workspace-b", None)
                .await
            {
                break row;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("abandoning the reservation did not restore launches");
    let restarted = first
        .start_script("workspace-b", "new-script", None, options(dir.path()))
        .await
        .unwrap();

    let final_ids = BTreeSet::from([
        shell.id,
        script.terminal_id,
        after_drop.id,
        restarted.terminal_id,
    ]);
    let prepared = second.prepare_drain().await.unwrap();
    assert_eq!(
        prepared
            .terminals
            .iter()
            .map(|row| row.id.clone())
            .collect::<BTreeSet<_>>(),
        final_ids
    );
    assert_eq!(prepared.scripts.len(), 2);
    #[cfg(target_os = "linux")]
    let identities: Vec<_> = prepared
        .terminals
        .iter()
        .map(|row| {
            let pid = row.pid.expect("running fixture has a direct child PID");
            (
                pid,
                birth(pid).expect("direct child must be alive before commit"),
            )
        })
        .collect();

    timeout(DEADLINE, prepared.commit())
        .await
        .expect("drain commit did not finish")
        .expect("the preparing connection could not commit");
    #[cfg(target_os = "linux")]
    for (pid, started) in identities {
        assert_ne!(
            birth(pid).as_ref(),
            Some(&started),
            "commit returned before child reaping"
        );
    }
    timeout(DEADLINE, worker)
        .await
        .expect("drained worker did not exit")
        .unwrap()
        .unwrap();
    // Keep the fallback stop sender alive until the worker has exited on its own.
    drop(stop);
    assert!(!record.exists());
    assert!(!Path::new(&endpoint).exists());
    assert!(!first.matches_registration(&record));
    assert!(second.list().await.is_err());
}

#[tokio::test]
async fn old_workers_do_not_receive_drain_requests() {
    let dir = private_dir();
    let endpoint = dir.path().join("legacy.sock");
    let listener = UnixListener::bind(&endpoint).unwrap();
    let descriptor: WorkerDescriptor = serde_json::from_value(json!({
        "version":1,"pid":std::process::id(),"endpoint":endpoint,"token":"legacy-fixture"
    }))
    .unwrap();

    let verify_handshake = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let hello = receive(&mut socket).await;
        assert_eq!(hello["version"], 1);
        assert_eq!(hello["token"], "legacy-fixture");
        let reply = br#"{"type":"authenticated","scripts":true}"#;
        socket.write_u32(reply.len() as u32).await.unwrap();
        socket.write_all(reply).await.unwrap();
        assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
    };
    let (connected, ()) = timeout(DEADLINE, async {
        tokio::join!(TerminalClient::connect(descriptor), verify_handshake)
    })
    .await
    .unwrap();
    let client = connected.unwrap();
    assert!(!client.supports_drain());
    // If prepare opens a second connection, fail right away rather than waiting for a reply.
    tokio::select! {
        biased;
        accepted = listener.accept() => panic!("legacy peer received a new connection: {}", accepted.is_ok()),
        result = timeout(DEADLINE, client.prepare_drain()) => assert!(result.unwrap().is_err()),
    }
}

#[tokio::test]
async fn a_prepared_drain_expires_without_closing_its_child() {
    let dir = private_dir();
    let record = dir.path().join("worker.json");
    let (stop, stopped) = oneshot::channel::<()>();
    let worker = tokio::spawn({
        let record = record.clone();
        async move {
            serve_worker(&record, async {
                let _ = stopped.await;
            })
            .await
        }
    });
    let descriptor = timeout(DEADLINE, async {
        loop {
            if let Ok(descriptor) = WorkerDescriptor::read(&record) {
                break descriptor;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker registration did not appear");
    let first = TerminalClient::connect(descriptor.clone()).await.unwrap();
    let second = TerminalClient::connect(descriptor).await.unwrap();
    let child = first.create(options(dir.path())).await.unwrap();
    #[cfg(target_os = "linux")]
    let original_birth = birth(child.pid.unwrap()).expect("fixture child must be live");

    let began = tokio::time::Instant::now();
    let stale = first.prepare_drain().await.unwrap();
    assert!(second.prepare_drain().await.is_err());
    // Keep the original socket open. Admission can return only after its server deadline.
    let fresh = timeout(DEADLINE, async {
        loop {
            if let Ok(prepared) = second.prepare_drain().await {
                break prepared;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("stale reservation did not release its admission freeze");
    assert!(
        began.elapsed() >= Duration::from_secs(10),
        "reservation expired before its ten-second deadline"
    );
    assert!(timeout(DEADLINE, stale.commit()).await.unwrap().is_err());
    assert_eq!(fresh.terminals.len(), 1);
    assert_eq!(fresh.terminals[0].id, child.id);
    assert_eq!(fresh.terminals[0].pid, child.pid);
    assert!(fresh.terminals[0].exit_code.is_none());
    let still_running = first.list().await.unwrap();
    assert_eq!(still_running.len(), 1);
    assert_eq!(still_running[0].id, child.id);
    assert!(still_running[0].exit_code.is_none());
    #[cfg(target_os = "linux")]
    assert_eq!(
        birth(child.pid.unwrap()).as_deref(),
        Some(original_birth.as_str())
    );
    timeout(DEADLINE, fresh.commit()).await.unwrap().unwrap();
    timeout(DEADLINE, worker).await.unwrap().unwrap().unwrap();
    drop(stop);
    assert!(!record.exists());
}

#[tokio::test]
async fn worker_cannot_publish_under_an_exclusively_locked_runtime_directory() {
    let dir = private_dir();
    let record = dir.path().join("worker.json");
    let lock = fs::File::open(dir.path()).unwrap();
    lock.try_lock().expect("lock disposable runtime directory");
    let refused = timeout(DEADLINE, serve_worker(&record, std::future::pending()))
        .await
        .expect("worker publication should immediately refuse the conflicting lock");
    assert!(matches!(
        refused,
        Err(pilsner_terminal::TerminalError::Retiring)
    ));
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    drop(lock);

    let (stop, stopped) = oneshot::channel::<()>();
    let worker = tokio::spawn({
        let record = record.clone();
        async move {
            serve_worker(&record, async {
                let _ = stopped.await;
            })
            .await
        }
    });
    timeout(DEADLINE, async {
        loop {
            if let Ok(descriptor) = WorkerDescriptor::read(&record) {
                assert!(TerminalClient::connect(descriptor).await.is_ok());
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker did not publish after unlocking the runtime directory");
    stop.send(()).unwrap();
    timeout(DEADLINE, worker).await.unwrap().unwrap().unwrap();
    assert!(!record.exists());
}
