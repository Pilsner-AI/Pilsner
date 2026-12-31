use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const ID: &str = "push_0123456789abcdef0123456789abcdef";
const APNS_TOKEN: &str = "apns:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn frame(attempt: u32, token: &str) -> Vec<u8> {
    line(serde_json::json!({
        "version":2,"deliveryId":ID,"attempt":attempt,"tokens":[token],"title":TITLE,"body":BODY
    }))
}

fn line(value: serde_json::Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.push(b'\n');
    bytes
}

async fn exchange<F>(
    receipts: &Receipts,
    request: &[u8],
    provider: impl FnOnce(Zeroizing<String>) -> F,
) -> Vec<u8>
where
    F: Future<Output = Outcome>,
{
    let (mut caller, adapter) = UnixStream::pair().unwrap();
    let (_, reply) = tokio::join!(handle(adapter, receipts, provider), async {
        caller.write_all(request).await.unwrap();
        caller.shutdown().await.unwrap();
        let mut buf = Vec::new();
        caller.read_to_end(&mut buf).await.unwrap_or(0);
        buf
    });
    reply
}

#[tokio::test]
async fn accepts_once_across_attempts_and_rejects_target_changes() {
    let receipts = Receipts::default();
    let sends = AtomicUsize::new(0);
    for attempt in [1, 1, 5] {
        let answer = exchange(&receipts, &frame(attempt, APNS_TOKEN), |token| {
            let sends = &sends;
            async move {
                assert_eq!(token.as_str(), APNS_TOKEN);
                sends.fetch_add(1, Ordering::Relaxed);
                Outcome::Accepted
            }
        })
        .await;
        assert!(answer.ends_with(b"\n") && answer.len() < 1024);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&answer).unwrap(),
            serde_json::json!({"version":2,"deliveryId":ID,"attempt":attempt,"outcome":"accepted"})
        );
    }
    let answer = exchange(&receipts, &frame(6, "fcm:other-token"), |_| async {
        panic!("an existing delivery must not change targets")
    })
    .await;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&answer).unwrap()["outcome"],
        "provider_rejected"
    );
    assert_eq!(sends.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn transient_failure_can_retry_with_a_later_attempt() {
    let receipts = Receipts::default();
    exchange(&receipts, &frame(1, APNS_TOKEN), |_| async {
        Outcome::ProviderUnavailable
    })
    .await;
    let entry = receipts.deliveries.lock().await[ID].clone();
    entry.receipt.lock().await.as_mut().unwrap().timestamp -= RETRY_COOLDOWN;
    let response = exchange(&receipts, &frame(2, APNS_TOKEN), |_| async {
        Outcome::Accepted
    })
    .await;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&response).unwrap()["outcome"],
        "accepted"
    );
}

#[tokio::test]
async fn blocked_delivery_does_not_block_an_unrelated_id_or_repeat_its_own_send() {
    use tokio::sync::Notify;
    let receipts = Receipts::default();
    let entered = Notify::new();
    let release = Notify::new();
    let first = frame(1, APNS_TOKEN);
    let duplicate = frame(2, APNS_TOKEN);
    let mut message: serde_json::Value = serde_json::from_slice(&first).unwrap();
    message["deliveryId"] = "push_11111111111111111111111111111111".into();
    let unrelated = line(message);
    let (first, (other, duplicate)) = tokio::join!(
        exchange(&receipts, &first, |_| async {
            entered.notify_one();
            release.notified().await;
            Outcome::Accepted
        }),
        async {
            entered.notified().await;
            let pending = exchange(&receipts, &duplicate, |_| async {
                panic!("duplicate provider call should not start")
            });
            tokio::pin!(pending);
            let other = tokio::select! {
                biased;
                _ = &mut pending => panic!("duplicate completed before first send"),
                response = timeout(Duration::from_secs(1),
                    exchange(&receipts, &unrelated, |_| async { Outcome::Accepted })) => {
                    response.expect("unrelated delivery must finish while the first is blocked")
                }
            };
            release.notify_one();
            (other, pending.await)
        }
    );
    for (answer, attempt) in [(first, 1), (other, 1), (duplicate, 2)] {
        let value: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(value["attempt"], attempt);
        assert_eq!(value["outcome"], "accepted");
    }
}

#[tokio::test]
async fn denies_metadata_user_content_extra_targets_and_oversized_frames() {
    let valid = frame(1, APNS_TOKEN);
    let mut value: serde_json::Value = serde_json::from_slice(&valid).unwrap();
    value["metadata"] = serde_json::json!({"workspace":"private"});
    let unknown = line(value.clone());
    value.as_object_mut().unwrap().remove("metadata");
    value["tokens"] = serde_json::json!([APNS_TOKEN, APNS_TOKEN]);
    let multiple = line(value.clone());
    value["tokens"] = serde_json::json!([APNS_TOKEN]);
    value["title"] = "private".into();
    let user_content = line(value);
    let mut oversized = valid.clone();
    oversized.resize(MAX_REQUEST + 1, b' ');
    for invalid in [
        unknown,
        multiple,
        user_content,
        [valid.clone(), valid].concat(),
        oversized,
    ] {
        assert!(
            exchange(&Receipts::default(), &invalid, |_| async {
                panic!("malformed wire must not reach provider")
            })
            .await
            .is_empty()
        );
    }
}
