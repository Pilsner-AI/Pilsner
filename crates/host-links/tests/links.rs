use axum::{
    extract::Request,
    middleware::{self, Next},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use pilsner_host_links::{
    MetadataPatch, Operation, Owner, Reachability, Registry, RelayEndpoint, RelayHost,
    RequestContext, Scope,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle, time::timeout};

struct Running {
    stop: oneshot::Sender<()>,
    task: JoinHandle<anyhow::Result<()>>,
}

impl Running {
    fn start(owner: Owner, endpoint: RelayEndpoint, count: Arc<AtomicUsize>) -> Self {
        Self::with_service(owner, endpoint, move |context, op| {
            let count = count.clone();
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                if matches!(&op, Operation::Agent { id } if id == "agt_missing") {
                    anyhow::bail!("synthetic application error");
                }
                let (method, args) = op.rpc();
                Ok(json!({"host":context.host_id,"device":context.device_id,
                "method":method,"args":args,"key":context.key}))
            }
        })
    }

    fn with_service<F, Fut>(owner: Owner, endpoint: RelayEndpoint, service: F) -> Self
    where
        F: Fn(RequestContext, Operation) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<Value>> + Send + 'static,
    {
        let (stop, signal) = oneshot::channel();
        let host = RelayHost::new(owner, endpoint);
        let task = tokio::spawn(async move {
            host.serve(
                async {
                    let _ = signal.await;
                },
                service,
            )
            .await
        });
        Self { stop, task }
    }

    async fn stop(self) {
        let _ = self.stop.send(());
        timeout(Duration::from_secs(5), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

async fn relay() -> (RelayEndpoint, JoinHandle<()>) {
    serve_relay(pilsner_relay::relay()).await
}

async fn serve_relay(router: axum::Router) -> (RelayEndpoint, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (RelayEndpoint::parse(&format!("ws://{addr}")).unwrap(), task)
}

#[tokio::test]
async fn tool_read_reaches_the_authenticated_handler_for_both_grants() {
    let root = TempDir::new().unwrap();
    let (endpoint, relay) = relay().await;
    let owner = Owner::open(&root.path().join("host"), "srv_tools").unwrap();
    let host = Running::with_service(
        owner.clone(),
        endpoint.clone(),
        |context, operation| async move {
            let Operation::ToolRead { method, args } = operation else {
                anyhow::bail!("expected a tool read");
            };
            Ok(json!({"scope":context.scope,"method":method,"args":args}))
        },
    );
    for (profile, scope) in [("read", Scope::Observe), ("write", Scope::Interact)] {
        let registry = Registry::open(&root.path().join(profile)).unwrap();
        let token = owner
            .invite(&endpoint, scope, Duration::from_secs(60))
            .unwrap();
        registry.pair(&token, profile).await.unwrap();
        let mut client = registry.connect("srv_tools").await.unwrap();
        let invalid = client
            .request(Operation::ToolRead {
                method: "agent.send".into(),
                args: json!({"agentId":"agt_one","prompt":"fixture"}),
            })
            .await
            .unwrap_err();
        assert_eq!(invalid.to_string(), "unsupported paired tool read");
        let args = json!({"agentId":"agt_one"});
        let operation = Operation::tool_read("agent.status", args.clone()).unwrap();
        assert_eq!(
            client.request(operation).await.unwrap(),
            json!({"scope":scope,"method":"agent.status","args":args}),
        );
    }
    host.stop().await;
    relay.abort();
}

#[tokio::test]
async fn overlapping_add_does_not_redeem_the_second_invitation() {
    let (entered, wait_for_first) = oneshot::channel();
    let (resume, paused) = oneshot::channel();
    let gate = Arc::new(Mutex::new(Some((entered, paused))));
    let app = pilsner_relay::relay().layer(middleware::from_fn(move |req: Request, next: Next| {
        let gate = gate.clone();
        async move {
            if req
                .uri()
                .query()
                .is_some_and(|query| query.split('&').any(|pair| pair == "role=client"))
            {
                let first = gate.lock().unwrap().take();
                if let Some((entered, paused)) = first {
                    entered.send(()).unwrap();
                    paused.await.unwrap();
                }
            }
            next.run(req).await
        }
    }));
    let (endpoint, relay) = serve_relay(app).await;
    let root = TempDir::new().unwrap();
    let path = root.path().join("registry");
    let owner = Owner::open(&root.path().join("owner"), "srv_overlap").unwrap();
    let service = Running::start(owner.clone(), endpoint.clone(), Arc::default());
    let invite = |scope| {
        owner
            .invite(&endpoint, scope, Duration::from_secs(600))
            .unwrap()
    };
    let first_token = invite(Scope::Observe);
    let second_token = invite(Scope::Interact);
    let first = Registry::open(&path).unwrap();
    let second = Registry::open(&path).unwrap();
    let add = tokio::spawn(async move {
        first
            .add(
                &first_token,
                "first",
                Some("First"),
                MetadataPatch::default(),
            )
            .await
    });
    timeout(Duration::from_secs(5), wait_for_first)
        .await
        .unwrap()
        .unwrap();

    // A writer can still use the SQLite database while redemption is paused.
    assert!(!second.remove("srv_unknown").unwrap());
    let busy = second
        .add(&second_token, "second", None, MetadataPatch::default())
        .await
        .unwrap_err();
    assert!(
        busy.to_string()
            .contains("another host registration is in progress")
    );
    let busy = second.pair(&second_token, "second").await.unwrap_err();
    assert!(
        busy.to_string()
            .contains("another host registration is in progress")
    );
    assert!(owner.devices().unwrap().is_empty());

    resume.send(()).unwrap();
    let accepted = add.await.unwrap().unwrap();
    assert_eq!(accepted.registration.scope, Scope::Observe);
    let duplicate = second
        .add(&second_token, "second", None, MetadataPatch::default())
        .await
        .unwrap_err();
    assert!(duplicate.to_string().contains("already registered"));
    assert_eq!(owner.devices().unwrap().len(), 1);
    assert_eq!(
        Registry::inspect(&path, "srv_overlap").unwrap(),
        Some(accepted)
    );
    let spare = Registry::open(&root.path().join("spare")).unwrap();
    assert_eq!(
        spare
            .add(&second_token, "second", None, MetadataPatch::default())
            .await
            .unwrap()
            .registration
            .scope,
        Scope::Interact
    );
    service.stop().await;
    relay.abort();
}

#[tokio::test]
async fn invitations_are_one_use_and_devices_reconnect_and_revoke_across_restart() {
    let root = TempDir::new().unwrap();
    let (endpoint, relay) = relay().await;
    let owner_path = root.path().join("owner");
    let registry_path = root.path().join("registry");
    let owner = Owner::open(&owner_path, "srv_one").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let first = Running::start(owner.clone(), endpoint.clone(), count.clone());
    let token = owner
        .invite(&endpoint, Scope::Interact, Duration::from_secs(600))
        .unwrap();
    let registry = Registry::open(&registry_path).unwrap();
    let challenger = Registry::open(&root.path().join("other-registry")).unwrap();
    let (a, b) = tokio::join!(
        registry.pair(&token, "fixture"),
        challenger.pair(&token, "another-fixture")
    );
    assert_ne!(a.is_ok(), b.is_ok(), "exactly one redemption succeeds");
    let winner = if a.is_ok() {
        &registry_path
    } else {
        &root.path().join("other-registry")
    };
    let grant = a.or(b).unwrap();
    assert!(registry.pair(&token, "replay").await.is_err());
    let mut client = Registry::open(winner)
        .unwrap()
        .connect("srv_one")
        .await
        .unwrap();
    let status = client.request(Operation::Status).await.unwrap();
    assert_eq!(status["host"], "srv_one");
    assert_eq!(status["device"], grant.device_id);
    let sent = client
        .request(Operation::SendPrompt {
            id: "agt_fake".into(),
            prompt: "Synthetic test".into(),
        })
        .await
        .unwrap();
    assert_eq!(sent["method"], "agent.send");
    assert_eq!(sent["args"]["prompt"], "Synthetic test");
    assert_ne!(status["key"], sent["key"]);
    client.close().await.unwrap();
    first.stop().await;
    drop(owner);

    let owner = Owner::open(&owner_path, "srv_one").unwrap();
    assert_eq!(owner.devices().unwrap().len(), 1);
    let second = Running::start(owner.clone(), endpoint.clone(), count.clone());
    let persisted = Registry::open(winner).unwrap();
    assert_eq!(persisted.hosts().unwrap(), vec![grant.clone()]);
    let mut active = persisted.connect("srv_one").await.unwrap();
    assert!(owner.revoke(&grant.device_id).unwrap());
    assert!(!owner.revoke(&grant.device_id).unwrap());
    assert!(active.request(Operation::Projects).await.is_err());
    assert!(persisted.connect("srv_one").await.is_err());
    assert_eq!(
        count.load(Ordering::SeqCst),
        2,
        "revoked request cannot reach host callback"
    );
    assert!(owner.devices().unwrap()[0].revoked_at.is_some());
    second.stop().await;
    relay.abort();
}

#[tokio::test]
async fn one_registry_connects_to_both_pinned_hosts_and_scope_limits_work() {
    let root = TempDir::new().unwrap();
    let (endpoint, relay) = relay().await;
    let first_owner = Owner::open(&root.path().join("one"), "srv_one").unwrap();
    let other_owner = Owner::open(&root.path().join("two"), "srv_two").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let first = Running::start(first_owner.clone(), endpoint.clone(), count.clone());
    let second = Running::start(other_owner.clone(), endpoint.clone(), count.clone());
    let registry = Registry::open(&root.path().join("registry")).unwrap();
    let first_token = first_owner
        .invite(&endpoint, Scope::Observe, Duration::from_secs(600))
        .unwrap();
    let second_token = other_owner
        .invite(&endpoint, Scope::Interact, Duration::from_secs(600))
        .unwrap();
    registry.pair(&first_token, "desktop").await.unwrap();
    registry.pair(&second_token, "desktop").await.unwrap();
    assert_eq!(registry.hosts().unwrap().len(), 2);
    let mut read = registry.connect("srv_one").await.unwrap();
    let mut write = registry.connect("srv_two").await.unwrap();
    assert!(
        read.request(Operation::SendPrompt {
            id: "agent".into(),
            prompt: "this cannot run".into()
        })
        .await
        .is_err()
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert_eq!(
        read.request(Operation::Workspaces).await.unwrap()["host"],
        "srv_one"
    );
    assert_eq!(
        write.request(Operation::Agents).await.unwrap()["host"],
        "srv_two"
    );

    let counterfeit = Owner::open(&root.path().join("counterfeit"), "srv_one").unwrap();
    let untrusted = counterfeit
        .invite(&endpoint, Scope::Interact, Duration::from_secs(600))
        .unwrap();
    assert!(
        registry
            .pair(&untrusted, "attempt")
            .await
            .unwrap_err()
            .to_string()
            .contains("key changed")
    );
    assert!(registry.remove("srv_two").unwrap());
    assert!(registry.connect("srv_two").await.is_err());
    first.stop().await;
    second.stop().await;
    relay.abort();
}

#[tokio::test]
async fn host_enforces_invite_expiry_and_pinned_noise_key() {
    let root = TempDir::new().unwrap();
    let (endpoint, relay) = relay().await;
    let owner = Owner::open(&root.path().join("owner"), "srv_fixture").unwrap();
    let registry = Registry::open(&root.path().join("registry")).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let server = Running::start(owner.clone(), endpoint.clone(), count);
    let token = owner
        .invite(&endpoint, Scope::Observe, Duration::from_secs(1))
        .unwrap();
    let prefix = "pilsner-invite-v1.";
    let bytes = URL_SAFE_NO_PAD
        .decode(token.strip_prefix(prefix).unwrap())
        .unwrap();
    let mut fields: Value = serde_json::from_slice(&bytes).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    // Altering the client-side expiration cannot extend the source DB grant.
    fields["expires"] = json!(4_000_000_000_i64);
    let invalid = format!(
        "{prefix}{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&fields).unwrap())
    );
    assert!(registry.pair(&invalid, "fixture").await.is_err());
    assert!(owner.devices().unwrap().is_empty());

    let token = owner
        .invite(&endpoint, Scope::Observe, Duration::from_secs(600))
        .unwrap();
    let bytes = URL_SAFE_NO_PAD
        .decode(token.strip_prefix(prefix).unwrap())
        .unwrap();
    let mut fields: Value = serde_json::from_slice(&bytes).unwrap();
    let wrong = Owner::open(&root.path().join("wrong"), "srv_other")
        .unwrap()
        .invite(&endpoint, Scope::Observe, Duration::from_secs(600))
        .unwrap();
    let wrong: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(wrong.strip_prefix(prefix).unwrap())
            .unwrap(),
    )
    .unwrap();
    fields["key"] = wrong["key"].clone();
    let invalid = format!(
        "{prefix}{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&fields).unwrap())
    );
    assert!(registry.pair(&invalid, "fixture").await.is_err());
    assert!(owner.devices().unwrap().is_empty());
    assert!(registry.pair(&token, "fixture").await.is_ok());
    server.stop().await;
    relay.abort();
}

#[test]
fn accepts_only_explicit_tls_or_literal_loopback_endpoints() {
    for invalid in [
        "ws://example.test/ws",
        "ws://localhost/ws",
        "https://example.test/ws",
        "wss://user:pass@example.test/ws",
        "wss://example.test/ws?role=server",
        "wss://example.test/ws#value",
    ] {
        assert!(RelayEndpoint::parse(invalid).is_err(), "{invalid}");
    }
    assert_eq!(
        RelayEndpoint::parse("wss://example.test")
            .unwrap()
            .to_string(),
        "wss://example.test/ws"
    );
    assert!(RelayEndpoint::parse("ws://[::1]:9876/ws").is_ok());
}

#[tokio::test]
async fn destination_label_and_recent_evidence_follow_the_active_registration() {
    let root = TempDir::new().unwrap();
    let (endpoint, relay) = relay().await;
    let owner = Owner::open(&root.path().join("owner"), "srv_fixture").unwrap();
    let path = root.path().join("registry");
    let registry = Registry::open(&path).unwrap();
    let dispatched = Arc::new(AtomicUsize::new(0));
    let service = Running::start(owner.clone(), endpoint.clone(), dispatched.clone());
    let invite = || {
        owner
            .invite(&endpoint, Scope::Observe, Duration::from_secs(600))
            .unwrap()
    };
    let registration = || Registry::destinations(&path).unwrap().pop().unwrap();
    let pair = registry
        .pair_with_label(&invite(), "fixture device", Some("Build computer"))
        .await
        .unwrap();
    assert_eq!(owner.devices().unwrap()[0].name, "fixture device");
    assert_eq!(registration().label.as_deref(), Some("Build computer"));
    assert_eq!(registration().status, None);

    let mut stale = registry.connect("srv_fixture").await.unwrap();
    assert_eq!(registration().status, Some(Reachability::RecentlyReachable));
    let db = rusqlite::Connection::open(path.join("registry.db")).unwrap();
    db.execute("UPDATE hosts SET observed_at=0", []).unwrap();
    assert_eq!(registration().status, None);

    let denied = stale
        .request(Operation::Agent {
            id: "agt_missing".into(),
        })
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("host_operation_failed"));
    assert_eq!(registration().status, Some(Reachability::RecentlyReachable));

    let deferred_invite = invite();
    registry.set_enabled("srv_fixture", false).unwrap().unwrap();
    let no_send = stale.request(Operation::Status).await.unwrap_err();
    assert!(no_send.to_string().contains("registered host is disabled"));
    let no_pair = registry
        .pair(&deferred_invite, "replacement device")
        .await
        .unwrap_err();
    assert!(no_pair.to_string().contains("registered host is disabled"));
    assert_eq!(owner.devices().unwrap().len(), 1);
    assert_eq!(dispatched.load(Ordering::SeqCst), 1);
    assert_eq!(registration().status, Some(Reachability::Disabled));
    registry.set_enabled("srv_fixture", true).unwrap().unwrap();
    assert_eq!(registration().status, None);

    let new = registry
        .pair(&deferred_invite, "replacement device")
        .await
        .unwrap();
    assert_ne!(new.device_id, pair.device_id);
    assert_eq!(registration().label.as_deref(), Some("Build computer"));
    assert_eq!(registration().status, None);
    assert!(stale.request(Operation::Status).await.is_err());
    assert_eq!(registration().status, None);
    assert!(registry.set_label("srv_fixture", None).unwrap());
    assert_eq!(registration().label, None);
    assert!(
        registry
            .set_label("srv_fixture", Some("invalid\nlabel"))
            .is_err()
    );

    let mut active = registry.connect("srv_fixture").await.unwrap();
    db.execute_batch(
        "CREATE TRIGGER synthetic_metadata_failure BEFORE UPDATE OF observation ON hosts
         BEGIN SELECT RAISE(ABORT, 'synthetic metadata failure'); END;",
    )
    .unwrap();
    active.request(Operation::Status).await.unwrap();
    db.execute_batch("DROP TRIGGER synthetic_metadata_failure")
        .unwrap();

    service.stop().await;
    relay.abort();
    assert!(relay.await.unwrap_err().is_cancelled());
    assert!(registry.connect("srv_fixture").await.is_err());
    assert_eq!(
        registration().status,
        Some(Reachability::RecentAttemptFailed)
    );
    assert!(registry.remove("srv_fixture").unwrap());
    assert!(Registry::destinations(&path).unwrap().is_empty());
}

#[tokio::test]
async fn connection_by_registration_never_falls_back_to_a_server_or_replacement() {
    let root = TempDir::new().unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let attempts = connections.clone();
    let router =
        pilsner_relay::relay().layer(middleware::from_fn(move |req: Request, next: Next| {
            let attempts = attempts.clone();
            async move {
                if req
                    .uri()
                    .query()
                    .is_some_and(|q| q.split('&').any(|p| p == "role=client"))
                {
                    attempts.fetch_add(1, Ordering::SeqCst);
                }
                next.run(req).await
            }
        }));
    let (endpoint, relay) = serve_relay(router).await;
    let owner = Owner::open(&root.path().join("owner"), "srv_exact").unwrap();
    let path = root.path().join("registry");
    let registry = Registry::open(&path).unwrap();
    let editor = Registry::open(&path).unwrap();
    let dispatched = Arc::new(AtomicUsize::new(0));
    let service = Running::start(owner.clone(), endpoint.clone(), dispatched.clone());
    let invite = || {
        owner
            .invite(&endpoint, Scope::Interact, Duration::from_secs(60))
            .unwrap()
    };
    let identifier = || {
        Registry::summaries(&path)
            .unwrap()
            .pop()
            .unwrap()
            .registration_id
    };

    let first = registry.pair(&invite(), "first").await.unwrap();
    let old_id = identifier();
    let mut old = registry.connect_registration(&old_id).await.unwrap();
    assert_eq!(
        old.request(Operation::Status).await.unwrap()["device"],
        first.device_id
    );

    let second = editor.pair(&invite(), "second").await.unwrap();
    let new_id = identifier();
    assert_ne!(old_id, new_id);
    assert_eq!(
        old.request(Operation::Status)
            .await
            .unwrap_err()
            .to_string(),
        "host registration changed"
    );
    let count = connections.load(Ordering::SeqCst);
    assert!(registry.connect_registration("srv_exact").await.is_err());
    assert!(registry.connect_registration(&old_id).await.is_err());
    editor
        .edit_registration(&new_id, None, None, Some(false), |_| Ok(()))
        .unwrap()
        .unwrap();
    assert!(registry.connect_registration(&new_id).await.is_err());
    assert_eq!(connections.load(Ordering::SeqCst), count);
    assert_eq!(dispatched.load(Ordering::SeqCst), 1);

    editor
        .edit_registration(&new_id, None, None, Some(true), |_| Ok(()))
        .unwrap()
        .unwrap();
    let mut active = registry.connect_registration(&new_id).await.unwrap();
    assert_eq!(
        active.request(Operation::Status).await.unwrap()["device"],
        second.device_id
    );
    assert!(owner.revoke(&second.device_id).unwrap());
    assert!(active.request(Operation::Status).await.is_err());
    assert!(registry.connect_registration(&new_id).await.is_err());
    assert_eq!(dispatched.load(Ordering::SeqCst), 2);

    editor.forget_registration(&new_id, |_| Ok(())).unwrap();
    let count = connections.load(Ordering::SeqCst);
    assert!(registry.connect_registration(&new_id).await.is_err());
    assert_eq!(connections.load(Ordering::SeqCst), count);
    service.stop().await;
    relay.abort();
}

#[tokio::test]
async fn changing_local_or_remote_authority_discards_an_inflight_reply() {
    for action in ["disable", "forget", "replace", "revoke"] {
        let root = TempDir::new().unwrap();
        let (endpoint, relay) = relay().await;
        let owner = Owner::open(&root.path().join("owner"), "srv_gated").unwrap();
        let path = root.path().join("registry");
        let registry = Registry::open(&path).unwrap();
        let editor = Registry::open(&path).unwrap();
        let (entered, active) = oneshot::channel();
        let (release, pending) = oneshot::channel();
        let gate = Arc::new(Mutex::new(Some((entered, pending))));
        let service =
            Running::with_service(owner.clone(), endpoint.clone(), move |_, operation| {
                let gate = gate.clone();
                async move {
                    assert!(matches!(operation, Operation::SendPrompt { .. }));
                    let (entered, pending) = gate.lock().unwrap().take().unwrap();
                    entered.send(()).unwrap();
                    pending.await.unwrap();
                    Ok(json!({"reply":"private response"}))
                }
            });
        let invite = || {
            owner
                .invite(&endpoint, Scope::Interact, Duration::from_secs(60))
                .unwrap()
        };
        let grant = registry.pair(&invite(), "first").await.unwrap();
        let id = Registry::summaries(&path)
            .unwrap()
            .pop()
            .unwrap()
            .registration_id;
        let mut client = registry.connect_registration(&id).await.unwrap();
        let request = client.request(Operation::SendPrompt {
            id: "agt_fixture".into(),
            prompt: "fixture message".into(),
        });
        let change = async {
            timeout(Duration::from_secs(5), active)
                .await
                .unwrap()
                .unwrap();
            match action {
                "disable" => {
                    editor
                        .edit_registration(&id, None, None, Some(false), |_| Ok(()))
                        .unwrap()
                        .unwrap();
                }
                "forget" => {
                    assert!(editor.forget_registration(&id, |_| Ok(())).unwrap());
                }
                "replace" => {
                    let replacement = editor.pair(&invite(), "replacement").await.unwrap();
                    assert_ne!(replacement.device_id, grant.device_id);
                }
                "revoke" => assert!(owner.revoke(&grant.device_id).unwrap()),
                _ => unreachable!(),
            }
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(request, change);
        let failure = result.unwrap_err();
        assert!(
            failure.to_string().contains("outcome unknown"),
            "{action}: dispatched write must not appear safe to retry"
        );
        if action == "revoke" {
            assert!(failure.is::<pilsner_host_links::DeviceRevoked>());
        }
        if action == "disable" {
            editor
                .edit_registration(&id, None, None, Some(true), |_| Ok(()))
                .unwrap()
                .unwrap();
        }
        assert!(client.request(Operation::Status).await.is_err(), "{action}");
        service.stop().await;
        relay.abort();
    }
}

#[tokio::test]
async fn over_budget_pairing_preserves_the_invitation() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("registry");
    let registry = Registry::open(&path).unwrap();
    let (endpoint, relay) = relay().await;
    let owner = Owner::open(&root.path().join("owner"), "srv_budget").unwrap();
    let service = Running::start(
        owner.clone(),
        endpoint.clone(),
        Arc::new(AtomicUsize::new(0)),
    );
    let token = owner
        .invite(&endpoint, Scope::Observe, Duration::from_secs(600))
        .unwrap();

    let metadata = |bytes: usize| {
        let mut fields = std::collections::BTreeMap::new();
        for n in 0..16 {
            let key = format!("m{n:02}");
            fields.insert(key.clone(), String::new());
            let overhead = serde_json::to_vec(&fields).unwrap().len();
            let added = (bytes - overhead).min(4096);
            fields.insert(key, "x".repeat(added));
            if overhead + added == bytes {
                break;
            }
        }
        let encoded = serde_json::to_string(&fields).unwrap();
        assert_eq!(encoded.len(), bytes);
        encoded
    };
    let mut db = rusqlite::Connection::open(path.join("registry.db")).unwrap();
    let tx = db.transaction().unwrap();
    let full = metadata(64 * 1024);
    for n in 0..32 {
        tx.execute(
            "INSERT INTO hosts(id,relay,key,device_id,scope,secret,metadata)
             VALUES (?1,?2,zeroblob(32),'dev_fixture','observe','private fixture',?3)",
            rusqlite::params![
                format!("srv_fixture_{n:02}"),
                endpoint.to_string(),
                if n == 31 { "{}" } else { &full }
            ],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let rows = Registry::summaries(&path).unwrap();
    let used = serde_json::to_vec(&rows).unwrap().len();
    let cap = 2 * 1024 * 1024;
    let filler = metadata(cap - used + 2 - 16);
    db.execute(
        "UPDATE hosts SET metadata=?1 WHERE id='srv_fixture_31'",
        [filler],
    )
    .unwrap();
    let before = Registry::summaries(&path).unwrap();
    assert_eq!(serde_json::to_vec(&before).unwrap().len(), cap - 16);

    let err = registry.pair(&token, "cannot fit").await.unwrap_err();
    assert!(
        err.to_string().contains("directory exceeds size limit"),
        "{err}"
    );
    assert!(owner.devices().unwrap().is_empty());
    assert_eq!(Registry::summaries(&path).unwrap(), before);
    let err = registry
        .add(
            &token,
            "cannot fit",
            Some("fixture"),
            MetadataPatch::default(),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("directory exceeds size limit"),
        "{err}"
    );
    assert!(owner.devices().unwrap().is_empty());
    assert_eq!(Registry::summaries(&path).unwrap(), before);

    assert!(registry.remove("srv_fixture_31").unwrap());
    let paired = registry.pair(&token, "fits now").await.unwrap();
    assert_eq!(paired.id, "srv_budget");
    assert_eq!(owner.devices().unwrap().len(), 1);
    service.stop().await;
    relay.abort();
}
