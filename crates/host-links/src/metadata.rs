use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

const MAX_ENTRIES: usize = 64;
pub(crate) const MAX_METADATA_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub struct MetadataPatch {
    set: BTreeMap<String, String>,
    remove: BTreeSet<String>,
}

impl MetadataPatch {
    /// Match the CLI's key=value syntax; later assignments win, then removals apply.
    pub fn parse(assignments: &[String], removals: &[String]) -> Result<Self> {
        ensure!(
            assignments.len().saturating_add(removals.len()) <= MAX_ENTRIES,
            "too many host metadata changes"
        );
        let mut patch = Self::default();
        for entry in assignments {
            let (key, value) = entry
                .split_once('=')
                .context("host metadata must use key=value")?;
            check_key(key)?;
            check_value(value)?;
            patch.set.insert(key.to_owned(), value.to_owned());
        }
        for key in removals {
            check_key(key)?;
            patch.remove.insert(key.clone());
        }
        Ok(patch)
    }

    pub(crate) fn apply(self, metadata: &mut BTreeMap<String, String>) -> Result<String> {
        metadata.extend(self.set);
        metadata.retain(|key, _| !self.remove.contains(key));
        encode(metadata)
    }
}

pub(crate) fn encode(metadata: &BTreeMap<String, String>) -> Result<String> {
    check_entries(metadata)?;
    let encoded = serde_json::to_string(metadata)?;
    ensure!(
        encoded.len() <= MAX_METADATA_BYTES,
        "host metadata is too large"
    );
    Ok(encoded)
}

pub(crate) fn decode(encoded: Option<String>) -> Result<BTreeMap<String, String>> {
    let encoded = encoded.context("invalid stored host metadata size")?;
    ensure!(
        encoded.len() <= MAX_METADATA_BYTES,
        "invalid stored host metadata size"
    );
    let parsed: BTreeMap<String, String> = serde_json::from_str(&encoded)
        .map_err(|_| anyhow::anyhow!("invalid stored host metadata"))?;
    check_entries(&parsed)?;
    Ok(parsed)
}

fn check_entries(metadata: &BTreeMap<String, String>) -> Result<()> {
    ensure!(metadata.len() <= MAX_ENTRIES, "too many host metadata keys");
    for (key, value) in metadata {
        check_key(key)?;
        check_value(value)?;
    }
    Ok(())
}

fn check_key(key: &str) -> Result<()> {
    ensure!(
        !key.trim().is_empty()
            && key.encode_utf16().count() <= 256
            && !key.chars().any(char::is_control)
            && !key.contains('='),
        "invalid host metadata key"
    );
    Ok(())
}

fn check_value(value: &str) -> Result<()> {
    ensure!(
        value.encode_utf16().count() <= 4096 && !value.chars().any(char::is_control),
        "invalid host metadata value"
    );
    Ok(())
}
