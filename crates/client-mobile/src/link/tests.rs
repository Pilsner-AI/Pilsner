use super::*;
use pilsner_host_links::{Owner, RelayEndpoint, RelayHost};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::net::TcpListener;

// The native bridge intentionally keeps one active invitation per process.
// Concurrent test devices must not replace each other's pending review.
static PAIRING: Mutex<()> = Mutex::new(());

// Exercise the same UTF-8 boundary, registry and encrypted relay as the phone.
fn call(dir: &Path, request: Value) -> Value {
    let path = dir.to_str().unwrap().as_bytes();
    let input = serde_json::to_vec(&request).unwrap();
    let mut output = vec![0; MAX_RESULT];
    // SAFETY: the three allocations are independent and live for the call.
    let length = unsafe {
        pilsner_mobile_link(
            path.as_ptr(),
            path.len(),
            input.as_ptr(),
            input.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    serde_json::from_slice(&output[..length]).unwrap()
}

#[test]
fn standalone_mobile_pairing_starts_tls_and_refuses_an_untrusted_peer() {
    use tokio::io::AsyncReadExt;
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::open(&temp.path().join("owner"), "srv_tls").unwrap();
    let runtime = RUNTIME.as_ref().unwrap();
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let relay = RelayEndpoint::parse(&format!("wss://{}", listener.local_addr().unwrap())).unwrap();
    let token = owner
        .invite(&relay, Scope::Observe, Duration::from_secs(120))
        .unwrap();
    let peer = runtime.spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut header = [0; 6];
        socket.read_exact(&mut header).await.unwrap();
        header
    });
    let dir = temp.path().join("phone");
    let pairing = PAIRING.lock().unwrap();
    let review = call(&dir, json!({"op":"review","invitation":token}));
    assert_eq!(review["ok"], true);
    let result = call(
        &dir,
        json!({"op":"join","reviewId":review["result"]["reviewId"],"deviceName":"Test"}),
    );
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"], UNCERTAIN);
    drop(pairing);
    let header = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), peer)
            .await
            .unwrap()
            .unwrap()
    });
    // An actual TLS handshake must precede any WebSocket traffic.
    assert_eq!((header[0], header[5]), (22, 1));
    assert_eq!(call(&dir, json!({"op":"list"}))["result"], json!([]));
}

#[test]
fn review_then_pair_and_read_through_real_relay() {
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::open(&temp.path().join("owner"), "srv_phone").unwrap();
    let runtime = RUNTIME.as_ref().unwrap();
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let relay = RelayEndpoint::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
    let forwarder = runtime.spawn(async move {
        axum::serve(listener, pilsner_relay::relay()).await.unwrap();
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let editor = Arc::new(AtomicBool::new(false));
    let grant = editor.clone();
    let dispatch_enabled = Arc::new(AtomicBool::new(false));
    let dispatch_capability = dispatch_enabled.clone();
    let run_enabled = Arc::new(AtomicBool::new(false));
    let run_capability = run_enabled.clone();
    let draft_enabled = Arc::new(AtomicBool::new(false));
    let draft_capability = draft_enabled.clone();
    let host = RelayHost::new(owner.clone(), relay.clone());
    let service = runtime.spawn(async move {
        host.serve(std::future::pending(),move |ctx,op| {
            let counter = counter.clone();
            let grant = grant.clone();
            let dispatch_capability = dispatch_capability.clone();
            let run_capability = run_capability.clone();
            let draft_capability = draft_capability.clone();
            async move {
                Ok(match op {
                    Operation::Status => json!({"status":"running","serverId":ctx.host_id,"pairedQueuePrompt":true,
                        "pairedExperiments":grant.load(Ordering::SeqCst), "pairedSwarm":1,
                        "pairedSharedMemory":usize::from(grant.load(Ordering::SeqCst)),
                        "pairedPackageInventory":usize::from(grant.load(Ordering::SeqCst)),
                        "pairedSwarmHandoffs":usize::from(grant.load(Ordering::SeqCst)),
                        "pairedSwarmDispatch":usize::from(dispatch_capability.load(Ordering::SeqCst)),
                        "pairedSwarmRunCreation":usize::from(run_capability.load(Ordering::SeqCst)),
                        "pairedSwarmDraftCreation":usize::from(draft_capability.load(Ordering::SeqCst))}),
                    Operation::DirectoryRead{request} => {
                        let (kind,mut payload) = match request["type"].as_str().unwrap() {
                            "fetch_agents_request" => ("fetch_agents_response",json!({
                                "entries":[{"agent":{"id":"agt_one","title":"Pilsner","status":"idle","other":"private"}}],
                                "pageInfo":{"hasMore":true,"nextCursor":"next"}
                            })),
                            "fetch_workspaces_request" => ("fetch_workspaces_response",json!({
                                "entries":[{"id":"ws_one","name":"Research fixture","cwd":"private"}],
                                "pageInfo":{"hasMore":false}
                            })),
                            "fetch_agent_timeline_request" => ("fetch_agent_timeline_response",json!({
                                "agentId":"agt_one","direction":"tail","projection":"projected","epoch":"e1",
                                "hasOlder":true,"hasNewer":false,"startCursor":{"epoch":"e1","seq":19},
                                "reset":false,"gap":false,"staleCursor":false,
                                "entries":[{"item":{"type":"assistant_message","text":"one reply"}},
                                           {"item":{"type":"tool_call","text":"private"}}]
                            })),
                            _ => panic!("unexpected read"),
                        };
                        payload["requestId"] = request["requestId"].clone();
                        json!({"type":"session","message":{"type":kind,"payload":payload}})
                    }
                    Operation::Memory{request} => {
                        assert_eq!(ctx.scope,Scope::Interact);
                        assert!(grant.load(Ordering::SeqCst));
                        assert_eq!(request["type"], "workspace.memory.shared.search.request");
                        json!({"type":"session","message":{"type":"workspace.memory.shared.search.response","payload":{
                            "requestId":request["requestId"],"workspaceId":request["workspaceId"],
                            "hits":[{"id":"note","title":"Public note","excerpt":"fixture excerpt"}]
                        }}})
                    }
                    Operation::PackageInventory{request} => {
                        assert_eq!(ctx.scope,Scope::Interact);
                        assert!(grant.load(Ordering::SeqCst));
                        json!({"type":"session","message":{"type":"workspace.packages.inventory.response","payload":{
                            "requestId":request["requestId"],"workspaceId":request["workspaceId"],
                            "hasMore":false,"packages":[{"id":"workspace-tool","version":"1","enabled":true,"pinned":true}]
                        }}})
                    }
                    Operation::SwarmHandoffs{request} => {
                        assert_eq!(ctx.scope,Scope::Interact);
                        assert!(grant.load(Ordering::SeqCst));
                        json!({"type":"session","message":{"type":"workspace.swarm.handoffs.response","payload":{
                            "requestId":request["requestId"],"workspaceId":request["workspaceId"],
                            "swarmId":request["swarmId"],"runId":request["runId"],
                            "revision":request["expectedRunRevision"],"handoffs":[],"hasMore":false
                        }}})
                    }
                    Operation::Experiment{request} => {
                        assert_eq!(ctx.scope,Scope::Interact);
                        assert!(grant.load(Ordering::SeqCst));
                        if request["type"] == "workspace.experiment.decision.request" {
                            if request["requestId"] == "refuse" {
                                return Err(std::io::Error::other("private fixture refusal").into());
                            }
                            // A reply that cannot be correlated is not a confirmed outcome.
                            return Ok(json!({"type":"session","message":{
                                "type":"workspace.experiment.decision.response",
                                "payload":{"requestId":"other-id"}
                            }}));
                        }
                        assert_eq!(request["type"], "workspace.experiment.list.request");
                        json!({"type":"session","message":{"type":"workspace.experiment.list.response","payload":{
                            "requestId":request["requestId"],"workspaceId":request["workspaceId"],"experiments":[]
                        }}})
                    }
                    Operation::Swarm{request} if request["action"] == "run" => {
                        assert_eq!(ctx.scope,Scope::Interact);
                        assert!(run_capability.load(Ordering::SeqCst));
                        assert_eq!(request["targetHostId"], ctx.host_id);
                        json!({"type":"session","message":{"type":"workspace.swarm.control.response","payload":{
                            "requestId":request["requestId"],"accepted":true,"swarmId":request["swarmId"],
                            "runId":"new-run","status":"running","revision":1,"policyRevision":1
                        }}})
                    }
                    Operation::Swarm{request} if request["type"] == "workspace.swarm.draft.request" => {
                        assert_eq!(ctx.scope,Scope::Interact);
                        assert!(draft_capability.load(Ordering::SeqCst));
                        assert_eq!(request["targetHostId"], ctx.host_id);
                        let mut payload = json!({"swarm":{"id":"new-draft"}});
                        if request["requestId"] != "lost" {
                            payload["requestId"] = request["requestId"].clone();
                        }
                        json!({"type":"session","message":{"type":"workspace.swarm.draft.response","payload":payload}})
                    }
                    Operation::Swarm{request} => {
                        assert_eq!(ctx.scope,Scope::Interact);
                        assert!(dispatch_capability.load(Ordering::SeqCst));
                        assert_eq!(request["type"], "workspace.swarm.node.request");
                        let payload = if request["requestId"] == "lost" {
                            json!({"accepted":true})
                        } else {
                            json!({"requestId":request["requestId"],"accepted":true,
                                "swarmId":request["swarmId"],"runId":request["runId"],"nodeId":request["nodeId"],
                                "attemptId":request["attemptId"],"revision":2,"policyRevision":1})
                        };
                        json!({"type":"session","message":{"type":"workspace.swarm.node.response","payload":payload}})
                    }
                    Operation::QueuePrompt{id,message_id,..} => {
                        assert_eq!(ctx.scope,Scope::Interact);
                        counter.fetch_add(1,Ordering::SeqCst);
                        if message_id == "host-error" {
                            return Err(std::io::Error::other("private fixture error after recording a send").into());
                        }
                        if message_id=="lost" { json!({"accepted":true}) } else {
                            json!({"agentId":id,"messageId":message_id,"accepted":true,"activeTurnBehavior":"queue"})
                        }
                    }
                    _ => panic!("unexpected operation"),
                })
            }
        }).await.unwrap();
    });

    for scope in [Scope::Observe, Scope::Interact] {
        let dir = temp.path().join(format!("{scope:?}"));
        let token = owner
            .invite(&relay, scope, Duration::from_secs(120))
            .unwrap();
        let preview = || call(&dir, json!({"op":"review","invitation":token}));
        let pairing = PAIRING.lock().unwrap();
        let initial = preview();
        assert_eq!(initial["result"]["serverId"], "srv_phone");
        assert!(!initial.to_string().contains("pilsner-invite"));
        assert!(!dir.exists());
        let canceled = initial["result"]["reviewId"].clone();
        assert_eq!(
            call(&dir, json!({"op":"dismiss","reviewId":canceled}))["ok"],
            true
        );
        let join = |id: &Value| {
            call(
                &dir,
                json!({"op":"join","reviewId":id,"deviceName":"Mobile","label":"Work"}),
            )
        };
        assert_eq!(join(&canceled)["error"], "invalid");
        let candidate = preview()["result"]["reviewId"].clone();
        let saved = join(&candidate);
        assert_eq!(saved["result"]["label"], "Work");
        assert_eq!(join(&candidate)["error"], "invalid");
        drop(pairing);
        assert_eq!(
            call(&dir, json!({"op":"list"}))["result"],
            json!([saved["result"]])
        );
        let id = &saved["result"]["registrationId"];
        let workspaces = call(&dir, json!({"op":"workspaces","registrationId":id}));
        assert_eq!(
            workspaces["result"],
            json!({"workspaces":[{"id":"ws_one","name":"Research fixture"}],"nextCursor":null})
        );
        let research = |kind: &str| {
            call(
                &dir,
                json!({"op":"research","registrationId":id,
            "request":{"type":kind,"workspaceId":"ws_one","requestId":"fixture"}}),
            )
        };
        let list = "workspace.experiment.list.request";
        let decide = |request_id| {
            call(
                &dir,
                json!({"op":"research","registrationId":id,"request":{
                    "type":"workspace.experiment.decision.request","requestId":request_id,
                    "runId":"run_one","decision":"discard","reason":"synthetic reason","idempotencyKey":"fixture"
                }}),
            )
        };
        let memory = || {
            call(
                &dir,
                json!({"op":"memory","registrationId":id,"request":{
                    "type":"workspace.memory.shared.search.request","requestId":"memory","workspaceId":"ws_one","query":"fixture"
                }}),
            )
        };
        assert_eq!(memory()["error"], UNAVAILABLE);
        let packages = || {
            call(
                &dir,
                json!({"op":"packageInventory","registrationId":id,"request":{
                    "type":"workspace.packages.inventory.request","requestId":"inventory","workspaceId":"ws_one"
                }}),
            )
        };
        assert_eq!(packages()["error"], UNAVAILABLE);
        let handoffs = || {
            call(
                &dir,
                json!({"op":"swarmHandoffs","registrationId":id,"request":{
                    "type":"workspace.swarm.handoffs.request","requestId":"handoffs","workspaceId":"ws_one",
                    "swarmId":"swarm","runId":"run","expectedRunRevision":2
                }}),
            )
        };
        assert_eq!(handoffs()["error"], UNAVAILABLE);
        assert_eq!(research(list)["error"], UNAVAILABLE);
        editor.store(true, Ordering::SeqCst);
        if scope == Scope::Interact {
            assert_eq!(memory()["result"]["payload"]["hits"][0]["id"], "note");
            assert_eq!(handoffs()["result"]["payload"]["handoffs"], json!([]));
            assert_eq!(
                packages()["result"]["payload"]["packages"][0]["pinned"],
                true
            );
            assert_eq!(
                research(list)["result"]["payload"]["experiments"],
                json!([])
            );
            assert_eq!(decide("refuse"), json!({"ok":false,"error":HOST_ERROR}));
            assert_eq!(decide("wrong-id"), json!({"ok":false,"error":UNCERTAIN}));
        } else {
            assert_eq!(memory()["error"], UNAVAILABLE);
            assert_eq!(packages()["error"], UNAVAILABLE);
            assert_eq!(handoffs()["error"], UNAVAILABLE);
            assert_eq!(research(list)["error"], UNAVAILABLE);
        }
        assert_eq!(research("schedule.create.request")["error"], INVALID);
        editor.store(false, Ordering::SeqCst);
        assert_eq!(research(list)["error"], UNAVAILABLE);
        let dispatch = |request_id| {
            call(
                &dir,
                json!({"op":"swarm","registrationId":id,"request":{
                    "type":"workspace.swarm.node.request","requestId":request_id,"swarmId":"graph","runId":"run",
                    "nodeId":"node","attemptId":"attempt","expectedRunRevision":1,"expectedPolicyRevision":1,
                    "idempotencyKey":"once","operation":{"action":"dispatch"}
                }}),
            )
        };
        assert_eq!(dispatch("old-host")["error"], UNAVAILABLE);
        dispatch_enabled.store(true, Ordering::SeqCst);
        let start = || {
            call(
                &dir,
                json!({"op":"swarm","registrationId":id,"request":{
                    "type":"workspace.swarm.control.request","requestId":"start","swarmId":"graph","action":"run",
                    "targetHostId":"srv_phone","expectedDefinitionDigest":"a".repeat(64),
                    "expectedPolicyRevision":1,"idempotencyKey":"start-once"
                }}),
            )
        };
        assert_eq!(start()["error"], UNAVAILABLE);
        run_enabled.store(true, Ordering::SeqCst);
        let draft = |request_id| {
            call(
                &dir,
                json!({"op":"swarm","registrationId":id,"request":{
                    "type":"workspace.swarm.draft.request","version":1,"requestId":request_id,
                    "workspaceId":"workspace","sourceSwarmId":"source","targetHostId":"srv_phone",
                    "expectedDefinitionDigest":"a".repeat(64),"expectedPolicyRevision":1,
                    "title":"Draft measurement","idempotencyKey":"draft-once"
                }}),
            )
        };
        assert_eq!(draft("old-host")["error"], UNAVAILABLE);
        draft_enabled.store(true, Ordering::SeqCst);
        if scope == Scope::Interact {
            assert_eq!(
                draft("confirmed")["result"]["payload"]["swarm"]["id"],
                "new-draft"
            );
            assert_eq!(draft("lost")["error"], UNCERTAIN);
            assert_eq!(start()["result"]["payload"]["runId"], "new-run");
            assert_eq!(
                dispatch("confirmed")["result"]["payload"]["attemptId"],
                "attempt"
            );
            assert_eq!(dispatch("lost")["error"], UNCERTAIN);
        } else {
            assert_eq!(draft("observe")["error"], UNAVAILABLE);
            assert_eq!(dispatch("observe")["error"], UNAVAILABLE);
            assert_eq!(start()["error"], UNAVAILABLE);
        }
        dispatch_enabled.store(false, Ordering::SeqCst);
        run_enabled.store(false, Ordering::SeqCst);
        draft_enabled.store(false, Ordering::SeqCst);
        let agents = || call(&dir, json!({"op":"agents","registrationId":id}));
        let page = agents();
        assert_eq!(page["result"]["agents"][0]["id"], "agt_one");
        assert_eq!(page["result"]["nextCursor"], "next");
        assert_eq!(page["result"]["canQueue"], scope == Scope::Interact);
        assert!(!page.to_string().contains("private"));
        let timeline = call(
            &dir,
            json!({"op":"timeline","registrationId":id,"agentId":"agt_one","direction":"tail"}),
        );
        assert_eq!(
            timeline["result"]["lines"],
            json!([{"role":"assistant","text":"one reply"}])
        );
        assert_eq!(
            timeline["result"]["earlier"],
            json!({"epoch":"e1","seq":19})
        );
        let queue = |key: &str| {
            call(
                &dir,
                json!({"op":"queue","registrationId":id,"agentId":"agt_one","prompt":"sample","messageId":key}),
            )
        };
        if scope == Scope::Interact {
            assert_eq!(queue("sample")["result"]["accepted"], true);
            assert_eq!(queue("lost")["error"], "uncertain");
            assert_eq!(queue("host-error"), json!({"ok":false,"error":"hostError"}));
            assert_eq!(calls.load(Ordering::SeqCst), 3);
        } else {
            assert_eq!(queue("refused")["error"], "unavailable");
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }
        let enable = |enabled| {
            call(
                &dir,
                json!({"op":"enable","registrationId":id,"enabled":enabled}),
            )
        };
        assert_eq!(enable(false)["ok"], true);
        assert_eq!(agents()["error"], "unavailable");
        assert_eq!(enable(true)["ok"], true);
        assert_eq!(agents()["ok"], true);
        let device = owner
            .devices()
            .unwrap()
            .into_iter()
            .find(|d| d.revoked_at.is_none())
            .unwrap();
        assert!(owner.revoke(&device.id).unwrap());
        assert_eq!(agents()["error"], "unavailable");
        assert_eq!(
            call(&dir, json!({"op":"forget","registrationId":id}))["ok"],
            true
        );
        assert_eq!(call(&dir, json!({"op":"list"}))["result"], json!([]));
    }
    service.abort();
    forwarder.abort();
}
