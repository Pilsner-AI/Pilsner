use super::*;
use pilsner_host_links::{Owner, RelayEndpoint, RelayHost};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;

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
    let host = RelayHost::new(owner.clone(), relay.clone());
    let service = runtime.spawn(async move {
        host.serve(std::future::pending(),move |ctx,op| {
            let counter = counter.clone();
            async move {
                Ok(match op {
                    Operation::Status => json!({"status":"running","serverId":ctx.host_id,"pairedQueuePrompt":true}),
                    Operation::DirectoryRead{request} => {
                        let (kind,mut payload) = match request["type"].as_str().unwrap() {
                            "fetch_agents_request" => ("fetch_agents_response",json!({
                                "entries":[{"agent":{"id":"agt_one","title":"Pilsner","status":"idle","other":"private"}}],
                                "pageInfo":{"hasMore":true,"nextCursor":"next"}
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
                    Operation::QueuePrompt{id,message_id,..} => {
                        assert_eq!(ctx.scope,Scope::Interact);
                        counter.fetch_add(1,Ordering::SeqCst);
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
        assert_eq!(
            call(&dir, json!({"op":"list"}))["result"],
            json!([saved["result"]])
        );
        let id = &saved["result"]["registrationId"];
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
            assert_eq!(calls.load(Ordering::SeqCst), 2);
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
