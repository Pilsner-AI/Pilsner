use anyhow::{Result, ensure};
use serde_json::Value;
use std::io::Read;

const MAX_STDIN: u64 = 8 * 1024 * 1024;

pub(crate) fn read(input: impl Read) -> Result<Value> {
    let mut bytes = Vec::new();
    input
        .take(MAX_STDIN + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("could not read RPC JSON from stdin"))?;
    ensure!(
        bytes.len() as u64 <= MAX_STDIN,
        "RPC JSON from stdin exceeds 8 MiB"
    );
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid RPC JSON from stdin"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_json_and_byte_limit_without_echoing_input() {
        let mut input = br#"{"text":"private fixture\n"}"#.to_vec();
        input.resize(MAX_STDIN as usize, b' ');
        assert_eq!(
            read(input.as_slice()).unwrap(),
            json!({"text": "private fixture\n"})
        );

        input.push(b' ');
        assert_eq!(
            read(input.as_slice()).unwrap_err().to_string(),
            "RPC JSON from stdin exceeds 8 MiB"
        );
        for invalid in [&b""[..], &b"\"private fixture\xff\""[..], &b"{} {}"[..]] {
            assert_eq!(
                read(invalid).unwrap_err().to_string(),
                "invalid RPC JSON from stdin"
            );
        }
    }
}
