//! Latest-state directory sequencing. The directory remains the owner of row data.
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

const MAX_ACTIVE: usize = 65_536;
const MAX_TOMBSTONES: usize = 5_000;

#[derive(Default)]
pub(crate) struct Versions {
    active: HashMap<String, ([u8; 32], u64)>,
    removed: HashMap<String, u64>,
    removal_order: BTreeMap<u64, String>,
    head: u64,
    expired_through: u64,
}

impl Versions {
    fn advance(&mut self) -> u64 {
        self.head = self
            .head
            .checked_add(1)
            .expect("directory sequence exhausted");
        self.head
    }

    pub(crate) fn replace(&mut self, id: &str, value: Option<&Value>) -> Option<u64> {
        if let Some(value) = value {
            if self.active.len() == MAX_ACTIVE && !self.active.contains_key(id) {
                return None;
            }
            // Serialization of an in-memory JSON value is infallible.
            let fingerprint = Sha256::digest(value.to_string()).into();
            if let Some((previous, seq)) = self.active.get(id)
                && *previous == fingerprint
            {
                return Some(*seq);
            }
            let seq = self.advance();
            self.active.insert(id.to_owned(), (fingerprint, seq));
            if let Some(removed) = self.removed.remove(id) {
                self.removal_order.remove(&removed);
            }
            return Some(seq);
        }

        if self.active.remove(id).is_none() {
            return self.removed.get(id).copied();
        }
        let seq = self.advance();
        self.removed.insert(id.to_owned(), seq);
        self.removal_order.insert(seq, id.to_owned());
        if self.removal_order.len() > MAX_TOMBSTONES
            && let Some((expired, id)) = self.removal_order.pop_first()
        {
            self.removed.remove(&id);
            self.expired_through = expired;
        }
        Some(seq)
    }

    /// Read from a complete projection of this directory and visibility scope.
    pub(crate) fn sync(
        &mut self,
        generation: &str,
        cursor: &Value,
        mut rows: Vec<(String, Value)>,
    ) -> Result<(Vec<Value>, Value)> {
        ensure!(rows.len() <= MAX_ACTIVE, "directory row limit exceeded");
        let mut ids = HashSet::with_capacity(rows.len());
        for (id, value) in &mut rows {
            ensure!(ids.insert(id.clone()), "duplicate directory row ID");
            let object = value
                .as_object_mut()
                .ok_or_else(|| anyhow::anyhow!("directory row must be an object"))?;
            object.remove("syncSeq");
        }

        let mut missing: Vec<_> = self
            .active
            .keys()
            .filter(|id| !ids.contains(*id))
            .cloned()
            .collect();
        missing.sort_unstable();
        for id in missing {
            self.replace(&id, None);
        }
        let mut current = Vec::with_capacity(rows.len());
        for (id, mut value) in rows {
            let seq = self
                .replace(&id, Some(&value))
                .expect("validated directory fits");
            value["syncSeq"] = json!(seq);
            current.push((seq, value));
        }

        let after = cursor["afterSeq"].as_u64();
        let reason = match (cursor["generation"].as_str(), after) {
            (Some(previous), _) if previous != generation => Some("generation_changed"),
            (None, _) | (_, None) => Some("no_cursor"),
            (_, Some(seq)) if seq < self.expired_through || seq > self.head => {
                Some("cursor_expired")
            }
            _ => None,
        };
        let mut metadata = json!({
            "generation": generation,
            "headSeq": self.head,
            "mode": if reason.is_some() { "snapshot" } else { "changes" },
            "removals": [],
        });
        if let Some(reason) = reason {
            metadata["reason"] = json!(reason);
        } else {
            let after = after.expect("changes require a cursor");
            current.retain(|(seq, _)| *seq > after);
            metadata["removals"] = Value::Array(
                self.removal_order
                    .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
                    .map(|(seq, id)| json!({ "id": id, "seq": seq }))
                    .collect(),
            );
        }
        current.sort_unstable_by_key(|(seq, _)| *seq);
        Ok((
            current.into_iter().map(|(_, value)| value).collect(),
            metadata,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(seq: u64) -> Value {
        json!({"generation":"g","afterSeq":seq})
    }

    fn row(id: &str, title: &str) -> (String, Value) {
        (id.into(), json!({"id":id,"title":title}))
    }

    #[test]
    fn repeated_reads_and_live_replacement_share_versions() -> Result<()> {
        let mut v = Versions::default();
        let (entries, initial) =
            v.sync("g", &Value::Null, vec![row("b", "old"), row("a", "one")])?;
        assert_eq!(
            initial,
            json!({"generation":"g","headSeq":2,"mode":"snapshot","reason":"no_cursor","removals":[]})
        );
        assert_eq!(
            entries
                .iter()
                .map(|e| e["syncSeq"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [1, 2]
        );

        let (entries, same) = v.sync("g", &cursor(2), vec![row("a", "one"), row("b", "old")])?;
        assert!(entries.is_empty());
        assert_eq!(
            same,
            json!({"generation":"g","headSeq":2,"mode":"changes","removals":[]})
        );
        let updated = row("b", "new").1;
        assert_eq!(v.replace("b", Some(&updated)), Some(3));
        assert_eq!(v.replace("b", Some(&updated)), Some(3));
        assert_eq!(v.replace("a", None), Some(4));
        assert_eq!(v.replace("a", None), Some(4));
        assert_eq!(v.replace("absent", None), None);

        let (entries, changes) = v.sync("g", &cursor(2), vec![row("b", "new")])?;
        assert_eq!(entries, [json!({"id":"b","title":"new","syncSeq":3})]);
        assert_eq!(changes["removals"], json!([{"id":"a","seq":4}]));
        let (entries, restored) =
            v.sync("g", &cursor(2), vec![row("a", "again"), row("b", "new")])?;
        assert_eq!(entries[1], json!({"id":"a","title":"again","syncSeq":5}));
        assert_eq!(restored["removals"], json!([]));
        Ok(())
    }

    #[test]
    fn dropped_tombstone_expires_only_earlier_cursors() -> Result<()> {
        let mut v = Versions::default();
        for n in 0..=MAX_TOMBSTONES {
            let (id, value) = row(&n.to_string(), "removed");
            v.replace(&id, Some(&value));
            v.replace(&id, None);
        }
        let (_, expired) = v.sync("g", &cursor(1), vec![])?;
        assert_eq!(expired["reason"], "cursor_expired");
        assert_eq!(expired["removals"], json!([]));

        let (_, boundary) = v.sync("g", &cursor(2), vec![])?;
        let removals = boundary["removals"].as_array().unwrap();
        assert_eq!(boundary["mode"], "changes");
        assert_eq!(removals.len(), MAX_TOMBSTONES);
        assert_eq!(removals.first().unwrap(), &json!({"id":"1","seq":4}));
        assert_eq!(removals.last().unwrap()["seq"], boundary["headSeq"]);
        assert_eq!(v.replace("0", None), None);

        let (_, ahead) = v.sync("g", &cursor(u64::MAX), vec![])?;
        assert_eq!(ahead["reason"], "cursor_expired");
        let (_, changed) = v.sync("other", &cursor(2), vec![])?;
        assert_eq!(changed["reason"], "generation_changed");
        Ok(())
    }

    #[test]
    fn invalid_full_read_cannot_change_state() -> Result<()> {
        let mut v = Versions::default();
        v.sync("g", &Value::Null, vec![row("valid", "before")])?;
        assert!(
            v.sync("g", &cursor(1), vec![row("new", "x"), row("new", "y")])
                .is_err()
        );
        let too_many = (0..=MAX_ACTIVE)
            .map(|n| row(&n.to_string(), "large"))
            .collect();
        assert!(v.sync("g", &cursor(1), too_many).is_err());
        let (entries, metadata) = v.sync("g", &cursor(1), vec![row("valid", "before")])?;
        assert!(entries.is_empty());
        assert_eq!(
            metadata,
            json!({"generation":"g","headSeq":1,"mode":"changes","removals":[]})
        );
        Ok(())
    }
}
