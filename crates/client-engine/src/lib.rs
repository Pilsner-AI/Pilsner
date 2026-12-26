//! Shared projection, synchronization and search for native and browser clients.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
mod chat_find;
mod drafts;
mod engine;
mod markdown;
mod outline;
mod rendered_find;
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

/// Adjacent text chunks may split a search term or Markdown syntax. Keep the
/// raw matcher streaming and buffer only the current assistant message for
/// rendered candidates.
pub struct Finder {
    literal: rendered_find::Pattern,
    visible: rendered_find::Pattern,
    matched: usize,
    current: Option<Location>,
    last: Option<i64>,
    assistant: Option<String>,
}
impl Finder {
    pub fn new(query: &str) -> Option<Self> {
        let pattern: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
        if pattern.is_empty() || pattern.len() > 1024 {
            return None;
        }
        Some(Self {
            literal: rendered_find::Pattern::new(pattern),
            visible: rendered_find::Pattern::new(
                query
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .flat_map(char::to_lowercase)
                    .collect(),
            ),
            matched: 0,
            current: None,
            last: None,
            assistant: None,
        })
    }
    pub fn finish(&mut self) -> Option<Location> {
        self.last = None;
        self.matched = 0;
        let assistant = self.assistant.take();
        let mut location = self.current.take()?;
        if let Some(markdown) = assistant {
            // The browser verifies candidates and computes exact highlight
            // offsets from its own rendered text. Keep literal hits too.
            location.count = location
                .count
                .max(rendered_find::count_visible(&markdown, &self.visible));
        }
        (location.count > 0).then_some(location)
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
        if self.current.is_none() && role == "assistant" {
            self.assistant = Some(String::new());
        }
        let entry = self.current.get_or_insert(Location {
            seq,
            role,
            count: 0,
        });
        entry.count += self.literal.count(text.chars(), &mut self.matched);
        rendered_find::append_markdown(&mut self.assistant, text);
        self.last = Some(seq);
        previous
    }
}

/// Collapse streamed text while keeping the exact source ranges for navigation.
pub fn project(rows: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(rows.len());
    let mut previous_source = None;
    for row in rows {
        let source = row_span(&row);
        // Canonical pages are ordered by source sequence. An adjacent replay
        // of an already delivered source range must not repeat visible text.
        if source.is_some() && source == previous_source {
            continue;
        }
        previous_source = source;
        if let Some(index) = continuation(&out, &row)
            && merge_chunks(&mut out[index], &row)
        {
            continue;
        }
        out.push(row);
    }
    out
}

fn span(start: &Value, end: &Value) -> Option<(u64, u64)> {
    start
        .as_u64()
        .zip(end.as_u64())
        .filter(|&(start, end)| start > 0 && start <= end && end < (1 << 53))
}

fn row_span(row: &Value) -> Option<(u64, u64)> {
    span(&row["seqStart"], &row["seqEnd"])
}

fn continuation(rows: &[Value], row: &Value) -> Option<usize> {
    let kind = row["item"]["type"].as_str()?;
    if !matches!(kind, "assistant_message" | "reasoning") {
        return None;
    }
    let (start, _) = row_span(row)?;
    let mut index = rows.len().checked_sub(1)?;
    let (_, mut covered) = row_span(&rows[index])?;
    let message_id = row["item"]["messageId"].as_str();
    if kind == "assistant_message" && !row["item"]["messageId"].is_null() && message_id.is_none() {
        return None;
    }
    // An identified assistant message can continue over user input recorded
    // mid-stream. Unrelated events and gaps still break the conversation.
    if kind == "assistant_message" && message_id.is_some() {
        while rows[index]["item"]["type"] == "user_message" {
            let (user_start, _) = row_span(&rows[index])?;
            index = index.checked_sub(1)?;
            let (_, end) = row_span(&rows[index])?;
            if end.saturating_add(1) < user_start {
                return None;
            }
            covered = covered.max(end);
        }
    }
    let previous = &rows[index];
    (previous["item"]["type"] == kind
        && previous["provider"] == row["provider"]
        && previous["turnId"] == row["turnId"]
        && (kind == "reasoning"
            || message_id.is_none()
            || previous["item"]["messageId"].as_str() == message_id)
        && covered.checked_add(1) == Some(start))
    .then_some(index)
}

fn merge_chunks(previous: &mut Value, row: &Value) -> bool {
    let Some(next) = row["item"]["text"].as_str() else {
        return false;
    };
    let Some(ranges) = merged_source_ranges(previous, row) else {
        return false;
    };
    let Value::String(text) = &mut previous["item"]["text"] else {
        return false;
    };
    text.push_str(next);
    previous["seqEnd"] = row["seqEnd"].clone();
    if previous.get("seq").is_some() {
        previous["seq"] = row["seqEnd"].clone();
    }
    if let Some(timestamp) = row.get("timestamp") {
        previous["timestamp"] = timestamp.clone();
    }
    let collapse = if row["item"]["type"] == "assistant_message" {
        if let Some(metrics) = row.get("turnMetrics").filter(|value| !value.is_null()) {
            previous["turnMetrics"] = metrics.clone();
        }
        "assistant_merge"
    } else {
        "reasoning_merge"
    };
    let mut tags = Vec::new();
    for tag in [&previous["collapsed"], &row["collapsed"]]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .chain([collapse])
    {
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    previous["collapsed"] = json!(tags);
    previous["sourceSeqRanges"] = Value::Array(ranges);
    true
}

fn merged_source_ranges(previous: &Value, row: &Value) -> Option<Vec<Value>> {
    let mut ranges = Vec::new();
    for entry in [previous, row] {
        let bounds = row_span(entry)?;
        if let Some(sources) = entry.get("sourceSeqRanges") {
            for source in sources.as_array()? {
                let pair = span(&source["startSeq"], &source["endSeq"])?;
                if pair.0 < bounds.0 || pair.1 > bounds.1 {
                    return None;
                }
                ranges.push(pair);
            }
            if sources.as_array()?.is_empty() {
                ranges.push(bounds);
            }
        } else {
            ranges.push(bounds);
        }
    }
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    Some(
        merged
            .into_iter()
            .map(|(start, end)| json!({"startSeq":start,"endSeq":end}))
            .collect(),
    )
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

    #[test]
    fn reasoning_keeps_the_final_timestamp_and_both_sets_of_tags() {
        let mut a = row(3, "First");
        a["item"] = json!({"type":"reasoning","text":"First","messageId":"one"});
        a["timestamp"] = json!("first");
        a["turnId"] = json!("turn");
        a["collapsed"] = json!(["identity"]);
        let mut b = row(4, " second");
        b["item"] = json!({"type":"reasoning","text":" second","messageId":"two"});
        b["timestamp"] = json!("second");
        b["turnId"] = json!("turn");
        b["collapsed"] = json!(["identity", "tool_lifecycle"]);
        let out = project(vec![a, b]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["item"]["text"], "First second");
        assert_eq!(out[0]["timestamp"], "second");
        assert_eq!(
            out[0]["collapsed"],
            json!(["identity", "tool_lifecycle", "reasoning_merge"])
        );
        assert_eq!(
            out[0]["sourceSeqRanges"],
            json!([{"startSeq":3,"endSeq":4}])
        );
    }

    #[test]
    fn identified_assistant_continues_across_user_rows_with_disjoint_source_ranges() {
        let mut a = row(10, "hello");
        a["item"]["messageId"] = json!("same");
        a["turnId"] = json!("turn");
        let steer = |seq| {
            let mut entry = row(seq, "steer");
            entry["item"]["type"] = json!("user_message");
            entry
        };
        let mut b = a.clone();
        b["item"]["text"] = json!(" there");
        b["seqStart"] = json!(12);
        b["seqEnd"] = json!(12);
        b["sourceSeqRanges"] = json!([{"startSeq":12,"endSeq":12}]);
        b["timestamp"] = json!("last");
        b["turnMetrics"] = json!({"durationMs": 1});
        let out = project(vec![a.clone(), steer(11), b.clone()]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["item"]["text"], "hello there");
        assert_eq!(out[0]["item"]["messageId"], "same");
        assert_eq!(out[0]["timestamp"], "last");
        assert_eq!(out[0]["turnMetrics"], json!({"durationMs":1}));
        assert_eq!(
            out[0]["sourceSeqRanges"],
            json!([{"startSeq":10,"endSeq":10},{"startSeq":12,"endSeq":12}])
        );
        assert_eq!(out[1]["item"]["type"], "user_message");
        b["item"].as_object_mut().unwrap().remove("messageId");
        assert_eq!(project(vec![a.clone(), steer(11), b]).len(), 3);
        let mut adjacent = row(11, " again");
        adjacent["turnId"] = json!("turn");
        assert_eq!(
            project(vec![a.clone(), adjacent.clone()])[0]["item"]["text"],
            "hello again"
        );
        adjacent["turnId"] = json!("other turn");
        assert_eq!(project(vec![a.clone(), adjacent.clone()]).len(), 2);
        adjacent["turnId"] = json!("turn");
        adjacent["provider"] = json!("other provider");
        assert_eq!(project(vec![a, adjacent]).len(), 2);
    }

    #[test]
    fn invalid_and_interrupted_source_sequences_do_not_merge() {
        for (a, b) in [
            (json!(u64::MAX), Value::Null),
            (json!(1), json!(-2)),
            (Value::Null, Value::Null),
        ] {
            let mut previous = row(1, "before");
            previous["seqEnd"] = a;
            let mut next = row(2, "after");
            next["seqStart"] = b;
            assert_eq!(project(vec![previous, next]).len(), 2);
        }
        let mut switched = row(2, "");
        switched["item"]["type"] = json!("provider_switch");
        assert_eq!(project(vec![row(1, "a"), switched, row(3, "b")]).len(), 3);
    }
}

#[cfg(target_arch = "wasm32")]
mod worker;
