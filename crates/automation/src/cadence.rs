use anyhow::{Context, Result};

/// Only accept intervals represented exactly by a five-field cron expression.
pub fn interval_cron(interval: &str) -> Result<String> {
    let number = |digits: &str| digits.parse::<u64>().unwrap_or(u64::MAX);
    // Paseo v0.21.3's legacy parser scans for digit/unit pairs and skips separators.
    let seconds = if interval.bytes().all(|b| b.is_ascii_digit()) {
        number(interval)
    } else {
        interval
            .split_inclusive(|c: char| !c.is_ascii_digit())
            .filter_map(|part| {
                let multiplier = match part.as_bytes().last()? {
                    b's' => 1,
                    b'm' => 60,
                    b'h' => 3600,
                    b'd' => 86400,
                    _ => return None,
                };
                let digits = &part[..part.len() - 1];
                (!digits.is_empty()).then(|| number(digits).saturating_mul(multiplier))
            })
            .reduce(u64::saturating_add)
            .with_context(|| {
                format!("Invalid duration format: {interval}. Use formats like: 5m, 30s, 1h, 2h30m")
            })?
    };
    let minutes = seconds / 60;
    let hours = minutes / 60;
    Ok(match (seconds % 60, minutes) {
        (0, 1..=59) if 60 % minutes == 0 => format!("*/{minutes} * * * *"),
        (0, 60) => "0 * * * *".into(),
        (0, 61..=1439) if minutes % 60 == 0 && 24 % hours == 0 => format!("0 */{hours} * * *"),
        (0, 1440) => "0 0 * * *".into(),
        _ => anyhow::bail!("{interval} cannot be represented faithfully by five-field cron"),
    })
}
