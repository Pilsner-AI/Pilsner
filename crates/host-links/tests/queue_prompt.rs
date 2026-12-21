use pilsner_host_links::{Operation, Scope};
use serde_json::json;

#[test]
fn only_interact_can_submit_bounded_queue_prompts() {
    let op = |id: &str, text: &str, key: &str| {
        Operation::queue_prompt(id.into(), text.into(), key.into())
    };
    let operation = op("agt_one", "Run fixture", "msg_01-abc").unwrap();
    assert!(Scope::Interact.allows(&operation));
    assert!(!Scope::Observe.allows(&operation));
    assert_eq!(operation.rpc(), ("paired.queue", json!({})));
    assert_eq!(
        serde_json::to_value(operation).unwrap(),
        json!({"type":"queue_prompt","id":"agt_one","prompt":"Run fixture","message_id":"msg_01-abc"})
    );
    for key in [
        "",
        "source:other",
        "with space",
        "nested/key",
        &"x".repeat(129),
    ] {
        assert!(op("agt_one", "Run fixture", key).is_err());
    }
    assert!(op("agt_one", &"x".repeat(12 * 1024 + 1), "ok").is_err());
    assert!(serde_json::from_value::<Operation>(json!({
        "type":"queue_prompt","id":"agt_one","prompt":"Run fixture","message_id":"ok","sourceAgentId":"other"
    })).is_err());
}
