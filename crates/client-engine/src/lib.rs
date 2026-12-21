//! Shared projection, synchronization and search for native and browser clients.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
mod chat_find;
mod drafts;
mod engine;
mod markdown;
mod outline;
mod timeline;
pub mod workspace;
pub use engine::{ClientEngine, MAX_INPUT_BYTES};

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub epoch: String,
    pub seq: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub direction: String,
    pub projection: String,
    pub whole_turns: bool,
    pub limit: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Cursor>,
}
pub fn resume(cursor: Option<Cursor>, applied: Option<Cursor>) -> Page {
    let cursor = match (cursor, applied) {
        (Some(old), Some(current)) if current.epoch == old.epoch && current.seq > old.seq => {
            Some(current)
        }
        (original, _) => original,
    };
    Page {
        direction: if cursor.is_some() { "after" } else { "tail" }.to_owned(),
        projection: "projected".into(),
        whole_turns: true,
        limit: 40,
        cursor,
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Location {
    pub seq: i64,
    pub role: &'static str,
    pub count: usize,
}

/// Adjacent text chunks may split a search term. Retain only a partial match,
/// never the conversation, while scanning one agent's indexed sequence.
pub struct Finder {
    pattern: Vec<char>,
    fail: Vec<usize>,
    matched: usize,
    current: Option<Location>,
    last: Option<i64>,
}
impl Finder {
    pub fn new(query: &str) -> Option<Self> {
        let pattern: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
        if pattern.is_empty() || pattern.len() > 1024 {
            return None;
        }
        let mut fail = vec![0; pattern.len()];
        for i in 1..pattern.len() {
            let mut j = fail[i - 1];
            while j > 0 && pattern[i] != pattern[j] {
                j = fail[j - 1];
            }
            if pattern[i] == pattern[j] {
                j += 1
            }
            fail[i] = j;
        }
        Some(Self {
            pattern,
            fail,
            matched: 0,
            current: None,
            last: None,
        })
    }
    pub fn finish(&mut self) -> Option<Location> {
        self.last = None;
        self.matched = 0;
        self.current.take().filter(|l| l.count != 0)
    }
    pub fn accept(&mut self, seq: i64, kind: &str, text: &str) -> Option<Location> {
        let role = match kind {
            "user_message" => "user",
            "assistant_message" | "text_delta" => "assistant",
            _ => return self.finish(),
        };
        let same = kind == "text_delta"
            && self.last == seq.checked_sub(1)
            && self
                .current
                .as_ref()
                .is_some_and(|row| row.role == "assistant");
        let previous = if same { None } else { self.finish() };
        let entry = self.current.get_or_insert(Location {
            seq,
            role,
            count: 0,
        });
        for ch in text.chars().flat_map(char::to_lowercase) {
            while self.matched > 0 && self.pattern[self.matched] != ch {
                self.matched = self.fail[self.matched - 1];
            }
            if self.pattern[self.matched] == ch {
                self.matched += 1;
            }
            if self.matched == self.pattern.len() {
                entry.count += 1;
                self.matched = 0;
            }
        }
        self.last = Some(seq);
        previous
    }
}

/// Collapse only adjacent deltas from the same turn. Preserve gaps, native IDs
/// and source ranges, so a projected page can still navigate to its source.
pub fn project(rows: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(rows.len());
    let mut previous_source = None;
    for row in rows {
        let source = row["seqStart"].as_u64().zip(row["seqEnd"].as_u64());
        // Canonical pages are ordered by source sequence. An adjacent replay
        // of an already delivered source range must not repeat visible text.
        if source.is_some() && source == previous_source {
            continue;
        }
        previous_source = source;
        let kind = row["item"]["type"].as_str().unwrap_or("");
        if matches!(kind, "assistant_message" | "reasoning")
            && let Some(last) = out.last_mut()
            && last["item"]["type"] == kind
            && last["provider"] == row["provider"]
            && last["turnId"] == row["turnId"]
            && last["item"]["messageId"] == row["item"]["messageId"]
            && last["seqEnd"].as_u64().and_then(|s| s.checked_add(1)) == row["seqStart"].as_u64()
            && let Some(next) = row["item"]["text"].as_str()
            && let Value::String(text) = &mut last["item"]["text"]
        {
            text.push_str(next);
            last["seqEnd"] = row["seqEnd"].clone();
            last["collapsed"] = json!([if kind == "reasoning" {
                "reasoning_merge"
            } else {
                "assistant_merge"
            }]);
            if let Some(ranges) = last["sourceSeqRanges"].as_array_mut()
                && let Some(range) = ranges.last_mut().and_then(Value::as_object_mut)
            {
                range.insert("endSeq".into(), row["seqEnd"].clone());
            }
            continue;
        }
        out.push(row);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(seq: u64, text: &str) -> Value {
        json!({
            "seqStart": seq, "seqEnd": seq,
            "provider": "codex",
            "item": { "type": "assistant_message", "text": text },
            "sourceSeqRanges": [{ "startSeq": seq, "endSeq": seq }],
            "collapsed": [],
        })
    }

    #[test]
    fn replayed_chunks_do_not_duplicate_text_or_extend_over_a_gap() {
        let a = row(4, "The seed");
        let b = row(5, " sprouted.");
        let projected = project(vec![a.clone(), a, b.clone(), b, row(8, "Later")]);
        assert_eq!(projected.len(), 2);
        assert_eq!(projected[0]["item"]["text"], "The seed sprouted.");
        assert_eq!(
            projected[0]["sourceSeqRanges"],
            json!([{ "startSeq": 4, "endSeq": 5 }])
        );
        assert_eq!(projected[1]["seqStart"], 8);
    }
}

#[cfg(target_arch = "wasm32")]
mod worker;
