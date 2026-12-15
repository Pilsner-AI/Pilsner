use anyhow::{Context, Result, ensure};
use pilsner_client::{Client, FinishStatus};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(clap::Args)]
pub(super) struct Wait {
    /// Exact agent ID, unique ID prefix or exact title.
    pub id: String,
    /// Seconds or a duration such as 30s, 2m or 1h30m. Does not stop the agent.
    #[arg(long,value_parser = parse_duration)]
    pub timeout: Option<Duration>,
}

pub(super) fn parse_duration(raw: &str) -> Result<Duration, String> {
    let invalid = || "expected a positive timeout, e.g. 30, 5m or 1h30m".to_string();
    let mut raw = raw.trim();
    let bare = raw.bytes().all(|v| v.is_ascii_digit());
    let mut total = 0_u64;
    while !raw.is_empty() {
        let end = raw.bytes().take_while(u8::is_ascii_digit).count();
        let value = raw[..end].parse::<u64>().map_err(|_| invalid())?;
        raw = &raw[end..];
        let factor = if bare {
            1
        } else {
            let unit = raw.as_bytes().first().ok_or_else(invalid)?;
            let factor = match unit {
                b's' => 1,
                b'm' => 60,
                b'h' => 3600,
                b'd' => 86400,
                _ => return Err(invalid()),
            };
            raw = &raw[1..];
            factor
        };
        total = total
            .checked_add(value.checked_mul(factor).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
    }
    if total == 0 {
        return Err(invalid());
    }
    if total > i32::MAX as u64 / 1000 {
        return Err("timeout exceeds 2147483 seconds".into());
    }
    Ok(Duration::from_secs(total))
}

pub(super) async fn settle(
    client: &mut Client,
    id: &str,
    timeout: Option<Duration>,
) -> Result<Value> {
    let reply = client.wait_for_finish(id, timeout).await?;
    let mut snapshot = reply.final_agent.with_context(|| {
        reply
            .error
            .clone()
            .unwrap_or_else(|| "agent not found".into())
    })?;
    let mut result = if let Some(data) = snapshot.get_mut("pilsnerRecord") {
        data.take()
    } else {
        snapshot.clone()
    };
    ensure!(
        result["id"].is_string() && result["id"] == snapshot["id"],
        "invalid wait result"
    );
    result["status"] = json!(match reply.status {
        FinishStatus::Idle => "idle",
        FinishStatus::Permission => "permission",
        FinishStatus::Timeout => "timeout",
        FinishStatus::Error => "error",
    });
    result["lastMessage"] = json!(reply.last_message);
    if let Some(error) = reply.error {
        result["error"] = json!(error);
    }
    if result["status"] == "permission" {
        result["pendingPermissions"] = snapshot["pendingPermissions"].take();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_matches_cli_units_and_never_wraps_the_server_timer() {
        for (input, seconds) in [("2", 2), (" 30s ", 30), ("1h30m", 5400), ("1d1m2s", 86462)] {
            assert_eq!(parse_duration(input), Ok(Duration::from_secs(seconds)));
        }
        for bad in [
            "",
            "0",
            "30ms",
            "-1",
            "2h3",
            "1ö",
            "25d",
            "18446744073709551615h",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }
}
