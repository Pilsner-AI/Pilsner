//! Boot-time bounds for the single-node relay.
use std::{ffi::OsString, fmt, time::Duration};

pub(crate) const MAX_FRAME: usize = 32 * 1024 * 1024 - 14;
pub(crate) const FRAME_OVERHEAD: usize = 64;

const CONNECTIONS: &str = "PILSNER_RELAY_MAX_CONNECTIONS";
const INGRESS: &str = "PILSNER_RELAY_INGRESS_BUDGET_BYTES";
const PENDING_FRAMES: &str = "PILSNER_RELAY_MAX_PENDING_FRAMES";
const PENDING_BYTES: &str = "PILSNER_RELAY_MAX_PENDING_BYTES";
const ATTACH_TIMEOUT: &str = "PILSNER_RELAY_DATA_ATTACH_TIMEOUT_MS";

const DEFAULT_CONNECTIONS: usize = 1024;
const DEFAULT_INGRESS: usize = 128 * 1024 * 1024;
const DEFAULT_PENDING_FRAMES: usize = 32;
const DEFAULT_PENDING_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub struct Limits {
    pub(crate) connections: usize,
    pub(crate) ingress: usize,
    pub(crate) pending_frames: usize,
    pub(crate) pending_bytes: usize,
    pub(crate) attach_timeout: Option<Duration>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: DEFAULT_CONNECTIONS,
            ingress: DEFAULT_INGRESS,
            pending_frames: DEFAULT_PENDING_FRAMES,
            pending_bytes: DEFAULT_PENDING_BYTES,
            attach_timeout: None,
        }
    }
}

impl Limits {
    pub fn from_env() -> Result<Self, InvalidLimit> {
        Self::from_values(|key| std::env::var_os(key))
    }

    /// Read the documented keys from a caller-provided source without mutating process state.
    pub fn from_values(
        mut lookup: impl FnMut(&'static str) -> Option<OsString>,
    ) -> Result<Self, InvalidLimit> {
        let mut read = |key, min, max| {
            lookup(key)
                .map(|raw| parse(key, &raw, min, max))
                .transpose()
        };
        Ok(Self {
            connections: read(CONNECTIONS, 1, DEFAULT_CONNECTIONS)?.unwrap_or(DEFAULT_CONNECTIONS),
            ingress: read(INGRESS, MAX_FRAME + FRAME_OVERHEAD, DEFAULT_INGRESS)?
                .unwrap_or(DEFAULT_INGRESS),
            pending_frames: read(PENDING_FRAMES, 1, DEFAULT_PENDING_FRAMES)?
                .unwrap_or(DEFAULT_PENDING_FRAMES),
            pending_bytes: read(PENDING_BYTES, 1, DEFAULT_PENDING_BYTES)?
                .unwrap_or(DEFAULT_PENDING_BYTES),
            attach_timeout: read(ATTACH_TIMEOUT, 1_000, 120_000)?
                .map(|ms| Duration::from_millis(ms as u64)),
        })
    }
}

#[derive(Debug)]
pub struct InvalidLimit {
    name: &'static str,
    min: usize,
    max: usize,
}

impl fmt::Display for InvalidLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} must be an integer from {} to {}",
            self.name, self.min, self.max
        )
    }
}

impl std::error::Error for InvalidLimit {}

fn parse(
    name: &'static str,
    raw: &OsString,
    min: usize,
    max: usize,
) -> Result<usize, InvalidLimit> {
    raw.to_str()
        .filter(|bytes| bytes.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|str| str.parse::<usize>().ok())
        .filter(|value| (min..=max).contains(value))
        .ok_or(InvalidLimit { name, min, max })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_boot_limits_fail_closed_without_echoing_the_input() {
        for (name, value) in [
            (CONNECTIONS, "0"),
            (CONNECTIONS, "1025"),
            (INGRESS, "33554481"),
            (PENDING_FRAMES, " 3"),
            (PENDING_BYTES, "fixture-private"),
            (ATTACH_TIMEOUT, "999"),
            (ATTACH_TIMEOUT, "120001"),
        ] {
            let error = Limits::from_values(|key| (key == name).then(|| value.into()))
                .err()
                .unwrap()
                .to_string();
            assert!(error.starts_with(name));
            assert!(!error.contains("fixture-private"));
        }
    }
}
