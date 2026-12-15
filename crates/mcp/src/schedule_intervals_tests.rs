use super::*;

#[test]
fn only_schedule_update_accepts_hidden_interval() {
    let update = definitions()
        .into_iter()
        .find(|tool| tool["name"] == "update_schedule")
        .unwrap();
    assert!(update["inputSchema"]["properties"].get("every").is_none());

    for tool in ["create_schedule", "create_heartbeat"] {
        assert!(prepare(tool, json!({"prompt":"test","every":"5m"})).is_err());
    }
    for (input, expected) in [
        (
            json!({"id":"job","every":" 5m ","cron":" "}),
            json!({"scheduleId":"job","every":"5m"}),
        ),
        (
            json!({"id":"job","every":"","cron":"*/5 * * * *","timezone":"UTC"}),
            json!({"scheduleId":"job","cron":"*/5 * * * *","timezone":"UTC"}),
        ),
    ] {
        assert_eq!(
            prepare("update_schedule", input),
            Ok(("schedule.tools.update", expected))
        );
    }
    assert_eq!(
        prepare(
            "update_schedule",
            json!({"id":"job","every":"5m","cron":"* * * * *"})
        ),
        Err("Specify at most one of every or cron")
    );
    assert_eq!(
        prepare(
            "update_schedule",
            json!({"id":"job","every":"5m","cron":" ","timezone":"UTC"})
        ),
        Err("timezone can only be used with cron")
    );
}
