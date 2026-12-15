//! Rust implementation of the Paseo provider-switch handoff format.
use pilsner_domain::Event;
use serde_json::{Value, json};
use std::collections::VecDeque;

const TAIL: usize = 80;
const BUDGET: usize = 100_000;
const METADATA: usize = 1_000;
const OMITTED: &str = "[Earlier chat history omitted]";
const PARTIAL: &str = "\n[Message truncated]\n";
const CLOSE: &str = "\n</chat-history-summary>";

pub(super) fn handoff(
    rows: &[Event],
    has_older: bool,
    from: &str,
    to: &str,
    title: &str,
    cwd: &str,
) -> (Option<String>, Value) {
    let (tail, dropped) = projected_tail(rows);
    let has_older = has_older || dropped;
    let mut entries = Vec::with_capacity(tail.len());
    for row in tail {
        let event = &rows[row.first];
        match row.kind {
            Kind::User => {
                if let Some(text) = text(event) {
                    entries.push(Activity::User(text.trim_matches(js_space)));
                }
            }
            Kind::Assistant => {
                if let Some(activity) = trimmed_assistant(&rows[row.first..=row.last]) {
                    entries.push(activity);
                }
            }
            Kind::Switch => {
                let name = |field| {
                    event.data[field]
                        .as_str()
                        .filter(|name| provider_label(name))
                };
                if let (Some(from), Some(to)) = (name("fromProvider"), name("toProvider")) {
                    entries.push(Activity::Switch(from, to));
                }
            }
            Kind::Hidden => {}
        }
    }
    if entries.is_empty() && !has_older {
        return (None, summary(0, 0, false, false));
    }

    let mut output = String::from(
        "<chat-history-summary>\nChat history from this Paseo conversation before switching from ",
    );
    push_prefix(&mut output, from.chars(), METADATA);
    output.push_str(" to ");
    push_prefix(&mut output, to.chars(), METADATA);
    output.push('.');
    for (label, field) in [("\nConversation: ", title), ("\nDirectory: ", cwd)] {
        let field = field.trim_matches(js_space);
        if !field.is_empty() {
            output.push_str(label);
            push_prefix(&mut output, field.chars(), METADATA);
        }
    }
    output.push_str("\n\n");
    let remaining = BUDGET - units(output.chars()) - CLOSE.len();
    let (included, budget_truncated) = fit(&mut output, &entries, remaining, has_older);
    output.push_str(CLOSE);
    let count = units(output.chars());
    (
        Some(output),
        summary(included, count, has_older, budget_truncated),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    User,
    Assistant,
    Switch,
    Hidden,
}

struct Row {
    kind: Kind,
    first: usize,
    last: usize,
    segment: usize,
}

fn projected_tail(rows: &[Event]) -> (VecDeque<Row>, bool) {
    let mut tail: VecDeque<Row> = VecDeque::with_capacity(TAIL);
    let mut dropped = false;
    let mut segment = 0;
    let mut previous_visible = None;
    for (index, event) in rows.iter().enumerate() {
        if index > 0 && rows[index - 1].seq.checked_add(1) != Some(event.seq) {
            segment += 1;
        }
        let kind = match event.kind.as_str() {
            "user_message" => Kind::User,
            "assistant_message" | "text_delta" => Kind::Assistant,
            "provider_switch" => Kind::Switch,
            "reasoning" | "reasoning_delta" | "tool_call" | "error" | "failed" | "interrupted"
            | "steer_uncertain" | "compaction" | "todo" => Kind::Hidden,
            "session_started" | "turn_started" | "completed" | "turn_completed" | "cancelled"
            | "turn_canceled" | "turn_failed" | "rewind" | "native" => {
                segment += 1;
                continue;
            }
            _ => continue,
        };
        if kind == Kind::Assistant
            && let Some(previous) = tail.iter_mut().rev().find(|row| row.kind != Kind::User)
            && previous.kind == Kind::Assistant
            && previous.segment == segment
            && (Some(previous.last) == previous_visible || message_id(event).is_some())
            && message_id(&rows[previous.first]) == message_id(event)
            && turn_id(&rows[previous.first]) == turn_id(event)
        {
            previous.last = index;
            previous_visible = Some(index);
            continue;
        }
        if tail.len() == TAIL {
            tail.pop_front();
            dropped = true;
        }
        previous_visible = Some(index);
        tail.push_back(Row {
            kind,
            first: index,
            last: index,
            segment,
        });
    }
    (tail, dropped)
}

fn text(event: &Event) -> Option<&str> {
    event.data["text"].as_str()
}

fn assistant_text(event: &Event) -> Option<&str> {
    matches!(event.kind.as_str(), "assistant_message" | "text_delta")
        .then(|| text(event))
        .flatten()
}

fn message_id(event: &Event) -> Option<&str> {
    event.data["messageId"]
        .as_str()
        .or(event.data["message_id"].as_str())
}

fn turn_id(event: &Event) -> Option<&str> {
    event.data["turnId"]
        .as_str()
        .or(event.data["turn_id"].as_str())
}

fn provider_label(name: &str) -> bool {
    matches!(
        name,
        "codex" | "claude" | "claude-code" | "acp" | "pi" | "omp" | "opencode" | "open_code"
    )
}

enum Activity<'a> {
    User(&'a str),
    Assistant {
        first: &'a str,
        middle: &'a [Event],
        last: &'a str,
    },
    Switch(&'a str, &'a str),
}

impl Activity<'_> {
    fn chars(&self) -> impl DoubleEndedIterator<Item = char> + '_ {
        let (label, first, middle, separator, last, suffix) = match *self {
            Self::User(text) => ("[User] ", text, &[][..], "", "", ""),
            Self::Assistant {
                first,
                middle,
                last,
            } => ("[Assistant] ", first, middle, "", last, ""),
            Self::Switch(from, to) => ("[Switched provider: ", from, &[][..], " -> ", to, "]"),
        };
        label
            .chars()
            .chain(first.chars())
            .chain(
                middle
                    .iter()
                    .filter_map(assistant_text)
                    .flat_map(str::chars),
            )
            .chain(separator.chars())
            .chain(last.chars())
            .chain(suffix.chars())
    }
}

fn trimmed_assistant(rows: &[Event]) -> Option<Activity<'_>> {
    let meaningful =
        |event| assistant_text(event).is_some_and(|text| !text.trim_matches(js_space).is_empty());
    let start = rows.iter().position(meaningful)?;
    let stop = rows.iter().rposition(meaningful)?;
    let first = assistant_text(&rows[start])?;
    if start == stop {
        return Some(Activity::Assistant {
            first: first.trim_matches(js_space),
            middle: &[],
            last: "",
        });
    }
    let last = assistant_text(&rows[stop])?;
    Some(Activity::Assistant {
        first: first.trim_start_matches(js_space),
        middle: &rows[start + 1..stop],
        last: last.trim_end_matches(js_space),
    })
}

fn fit(
    output: &mut String,
    entries: &[Activity<'_>],
    budget: usize,
    has_older: bool,
) -> (usize, bool) {
    if entries.is_empty() {
        output.push_str(OMITTED);
        return (0, false);
    }

    let lengths: Vec<_> = entries.iter().map(|entry| units(entry.chars())).collect();
    let full: usize = lengths.iter().sum::<usize>() + entries.len() - 1;
    if full + if has_older { OMITTED.len() + 1 } else { 0 } <= budget {
        if has_older {
            output.push_str(OMITTED);
            output.push('\n');
        }
        join(output, entries);
        return (entries.len(), false);
    }

    output.push_str(OMITTED);
    output.push('\n');
    let mut remaining = budget - OMITTED.len() - 1;
    let mut start = entries.len();
    for (index, length) in lengths.iter().enumerate().rev() {
        let need = length + usize::from(start < entries.len());
        if need > remaining {
            break;
        }
        remaining -= need;
        start = index;
    }
    if start < entries.len() {
        join(output, &entries[start..]);
        return (entries.len() - start, true);
    }

    let newest = entries.last().expect("nonempty");
    if remaining > PARTIAL.len() + 2 {
        let available = remaining - PARTIAL.len();
        let head = available.div_ceil(2);
        push_prefix(output, newest.chars(), head);
        output.push_str(PARTIAL);
        let mut reverse_tail = String::new();
        push_prefix(&mut reverse_tail, newest.chars().rev(), available - head);
        output.extend(reverse_tail.chars().rev());
    } else {
        push_prefix(output, newest.chars(), remaining);
    }
    (1, true)
}

fn join(output: &mut String, entries: &[Activity<'_>]) {
    for (index, entry) in entries.iter().enumerate() {
        if index != 0 {
            output.push('\n');
        }
        output.extend(entry.chars());
    }
}

pub(super) fn js_space(c: char) -> bool {
    c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace())
}

fn units(chars: impl Iterator<Item = char>) -> usize {
    chars.map(char::len_utf16).sum()
}

pub(super) fn push_prefix(
    output: &mut String,
    chars: impl Iterator<Item = char>,
    mut remaining: usize,
) {
    for c in chars {
        if remaining == 0 {
            break;
        }
        let size = c.len_utf16();
        if size > remaining {
            // JavaScript slicing can split a surrogate pair; Rust represents that unit as U+FFFD.
            output.push(char::REPLACEMENT_CHARACTER);
            break;
        }
        output.push(c);
        remaining -= size;
    }
}

fn summary(included: usize, count: usize, has_older: bool, budget_truncated: bool) -> Value {
    let mut reasons = Vec::new();
    if has_older {
        reasons.push("tail_window_limit");
    }
    if budget_truncated {
        reasons.push("char_budget");
    }
    let mut value = json!({
        "includedItems": included,
        "truncated": !reasons.is_empty(),
        "charCount": count,
        "budgetChars": BUDGET,
    });
    if !reasons.is_empty() {
        value["omittedReasons"] = json!(reasons);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64, kind: &str, data: Value) -> Event {
        Event {
            agent_id: "fixture".into(),
            seq,
            kind: kind.into(),
            data,
            at: String::new(),
        }
    }

    #[test]
    fn remembers_chat_and_switches_without_opaque_data() {
        let rows = [
            event(
                1,
                "user_message",
                json!({"text":" \u{feff}Please inspect. ", "images":["image private"],"sender":{"title":"sender private"}}),
            ),
            event(
                2,
                "native",
                json!({"payload":{"token":"credential private"}}),
            ),
            event(
                3,
                "tool_call",
                json!({"name":"tool private","input":"input private"}),
            ),
            event(4, "reasoning_delta", json!({"text":"thought private"})),
            event(5, "text_delta", json!({"text":" I found"})),
            event(
                6,
                "usage_updated",
                json!({"usage":{"usage":"usage private"}}),
            ),
            event(7, "assistant_message", json!({"text":" the fix. "})),
            event(
                8,
                "provider_switch",
                json!({"fromProvider":"claude","toProvider":"pi","toSessionId":"session private"}),
            ),
        ];
        let (text, context) = handoff(&rows, false, "pi", "codex", " Bug fix ", " /fixture ");
        let expected = concat!(
            "<chat-history-summary>\n",
            "Chat history from this Paseo conversation before switching from pi to codex.\n",
            "Conversation: Bug fix\nDirectory: /fixture\n\n",
            "[User] Please inspect.\n[Assistant] I found the fix.\n",
            "[Switched provider: claude -> pi]\n</chat-history-summary>"
        );
        assert_eq!(text.as_deref(), Some(expected));
        assert_eq!(
            context,
            json!({"includedItems":3,"truncated":false,"charCount":expected.len(),"budgetChars":100_000})
        );
    }

    #[test]
    fn projects_before_counting_the_window_and_preserves_turn_boundaries() {
        let mut rows = vec![event(1, "user_message", json!({"text":"Old prompt"}))];
        rows.extend((2..=100).map(|seq| event(seq, "text_delta", json!({"text":"x"}))));
        for i in 0..79 {
            rows.push(event(
                i + 101,
                "assistant_message",
                json!({"messageId": format!("message-{i}"), "text":format!("Step {i}")}),
            ));
        }
        let (text, context) = handoff(&rows, false, "claude", "codex", "", "");
        let text = text.unwrap();
        assert_eq!(context["includedItems"], 80);
        assert_eq!(context["omittedReasons"], json!(["tail_window_limit"]));
        assert!(text.contains(&format!(
            "[Assistant] {}\n[Assistant] Step 0",
            "x".repeat(99)
        )));
        assert!(!text.contains("Old prompt"));
    }

    #[test]
    fn explicit_assistant_ids_continue_across_steered_user_rows() {
        let rows = [
            event(
                10,
                "assistant_message",
                json!({"text":"Start ","messageId":"m"}),
            ),
            event(11, "user_message", json!({"text":"Steer"})),
            event(12, "text_delta", json!({"text":"finish","messageId":"m"})),
            event(
                14,
                "text_delta",
                json!({"text":"after gap","messageId":"m"}),
            ),
        ];
        let (text, context) = handoff(&rows, true, "claude", "codex", "", "");
        assert!(
            text.unwrap()
                .contains("[Assistant] Start finish\n[User] Steer\n[Assistant] after gap")
        );
        assert_eq!(context["includedItems"], 3);
    }

    #[test]
    fn large_newest_message_retains_both_ends_with_exact_utf16_budget() {
        let giant = format!("START{}END", "\u{1f44b}".repeat(100_000));
        let rows = [
            event(1, "user_message", json!({"text":"Earlier prompt"})),
            event(2, "assistant_message", json!({"text":giant})),
        ];
        let (text, context) = handoff(&rows, true, "claude", "codex", "", "");
        let text = text.unwrap();
        assert_eq!(
            context["omittedReasons"],
            json!(["tail_window_limit", "char_budget"])
        );
        assert_eq!(context["charCount"], BUDGET);
        assert_eq!(context["includedItems"], 1);
        assert_eq!(text.encode_utf16().count(), BUDGET);
        assert!(text.contains("[Assistant] START"));
        assert!(text.contains("[Message truncated]"));
        assert!(text.ends_with("END\n</chat-history-summary>"));
        assert!(!text.contains("Earlier prompt"));
    }

    #[test]
    fn empty_curated_history_only_renders_a_marker_if_older_rows_exist() {
        let (text, context) = handoff(&[], false, "pi", "codex", "", "");
        assert!(text.is_none());
        assert_eq!(
            context,
            json!({"includedItems":0,"truncated":false,"charCount":0,"budgetChars":100_000})
        );
        let (text, context) = handoff(&[], true, "pi", "codex", "", "");
        assert!(
            text.unwrap()
                .contains("[Earlier chat history omitted]\n</chat-history-summary>")
        );
        assert_eq!(context["omittedReasons"], json!(["tail_window_limit"]));
    }
}
