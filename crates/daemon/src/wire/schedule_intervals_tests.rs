use super::*;

#[test]
fn legacy_mcp_interval_uses_only_exact_five_field_cron() -> Result<()> {
    for (interval, expression) in [
        ("60", "*/1 * * * *"),
        ("5m", "*/5 * * * *"),
        ("1h", "0 * * * *"),
        ("1h 60m", "0 */2 * * *"),
        ("24h", "0 0 * * *"),
        ("1d", "0 0 * * *"),
    ] {
        assert_eq!(interval_cron(interval)?, expression);
    }
    for interval in [
        "0",
        "59s",
        "7m",
        "90m",
        "5h",
        "25h",
        "2d",
        "99999999999999999999999h",
    ] {
        assert_eq!(
            interval_cron(interval).unwrap_err().to_string(),
            format!("{interval} cannot be represented faithfully by five-field cron")
        );
    }
    assert!(
        interval_cron("daily")
            .unwrap_err()
            .to_string()
            .contains("Invalid duration format: daily")
    );
    Ok(())
}

#[test]
fn mcp_interval_edit_inherits_cron_timezone() -> Result<()> {
    let current = Trigger::ZonedCron {
        expression: "0 9 * * *".into(),
        timezone: "America/New_York".into(),
    };
    assert_eq!(
        mcp_cadence_update(&json!({"every":"2h","cron":" "}), &current)?,
        Some(Trigger::ZonedCron {
            expression: "0 */2 * * *".into(),
            timezone: "America/New_York".into()
        })
    );
    assert_eq!(
        mcp_cadence_update(&json!({"every":" ","cron":" "}), &current)?,
        None
    );
    assert_eq!(
        mcp_cadence_update(&json!({"every":"2h","cron":" ","timezone":"UTC"}), &current)
            .unwrap_err()
            .to_string(),
        "timezone can only be used with cron"
    );
    Ok(())
}
