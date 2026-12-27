use crate::ProviderError;
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

const RESPONSE: &str = "mockAssistantResponse";
const RESPONSES: &str = "mockAssistantResponses";
const STREAM: &str = "mockStreamingAssistantResponse";
const STREAM_CHUNKS: &str = "mockStreamingAssistantChunks";
const REASONING: &str = "mockReasoningResponse";
const REASONING_CHUNKS: &str = "mockReasoningChunks";
const INTERVAL: &str = "mockStreamingAssistantIntervalMs";
const REJECTIONS: &str = "mockPromptRejections";
const REWIND_ERROR: &str = "mockRewindError";
const STEER_FAILURES: &str = "mockSteerAmbiguousFailures";
const MAX_BYTES: usize = 256 * 1024;
const MAX_RESPONSES: usize = 100;
const MAX_CHUNKS: usize = 16_384;
const DEFAULT_INTERVAL: u64 = 20;
const MAX_STREAM_MS: u64 = 120_000;
pub(crate) const STREAM_END: &str = "\n\n_(end of synthetic stream)_\n";

#[derive(Clone, Default)]
pub struct MockFixture {
    response: Option<String>,
    responses: Vec<String>,
    stream: Option<Vec<String>>,
    reasoning: Vec<String>,
    interval: u64,
    cursor: usize,
    prompt_rejections: u8,
    rewind_error: Option<String>,
    steer_failures: u8,
}

fn invalid() -> ProviderError {
    ProviderError::Protocol("invalid mock fixture options".into())
}

impl MockFixture {
    pub fn supports_key(key: &str) -> bool {
        matches!(
            key,
            RESPONSE
                | RESPONSES
                | STREAM
                | STREAM_CHUNKS
                | REASONING
                | REASONING_CHUNKS
                | INTERVAL
                | REJECTIONS
                | REWIND_ERROR
                | STEER_FAILURES
        )
    }

    pub fn parse(options: &BTreeMap<String, Value>) -> Result<Self, ProviderError> {
        let mut config = Self {
            interval: DEFAULT_INTERVAL,
            ..Self::default()
        };
        let mut total = 0usize;
        let mut text = |value: &Value| {
            let text = value.as_str().ok_or_else(invalid)?;
            total += text.len();
            if total > MAX_BYTES {
                return Err(invalid());
            }
            Ok(text.to_owned())
        };
        for (key, value) in options {
            match key.as_str() {
                RESPONSE => config.response = Some(text(value)?),
                RESPONSES => {
                    let list = value
                        .as_array()
                        .filter(|list| list.len() <= MAX_RESPONSES)
                        .ok_or_else(invalid)?;
                    config.responses = list.iter().map(&mut text).collect::<Result<_, _>>()?;
                }
                STREAM => {
                    if config.stream.is_some() {
                        return Err(invalid());
                    }
                    config.stream = Some(chunks(&text(value)?));
                }
                STREAM_CHUNKS => {
                    if config.stream.is_some() {
                        return Err(invalid());
                    }
                    let list = value
                        .as_array()
                        .filter(|list| !list.is_empty() && list.len() <= MAX_CHUNKS)
                        .ok_or_else(invalid)?;
                    config.stream = Some(list.iter().map(&mut text).collect::<Result<_, _>>()?);
                }
                REASONING | REASONING_CHUNKS => {
                    if !config.reasoning.is_empty() {
                        return Err(invalid());
                    }
                    config.reasoning = if key == REASONING {
                        vec![text(value)?]
                    } else {
                        value
                            .as_array()
                            .filter(|list| (1..=MAX_CHUNKS).contains(&list.len()))
                            .ok_or_else(invalid)?
                            .iter()
                            .map(&mut text)
                            .collect::<Result<_, _>>()?
                    };
                }
                REWIND_ERROR => {
                    let message = text(value)?;
                    if message.len() > 1024 || message.chars().any(char::is_control) {
                        return Err(invalid());
                    }
                    config.rewind_error = (!message.is_empty()).then_some(message);
                }
                INTERVAL => {
                    config.interval = value
                        .as_u64()
                        .filter(|ms| (1..=1000).contains(ms))
                        .ok_or_else(invalid)?
                }
                REJECTIONS => {
                    config.prompt_rejections = value
                        .as_u64()
                        .filter(|count| *count <= 20)
                        .ok_or_else(invalid)? as u8
                }
                STEER_FAILURES => {
                    config.steer_failures = value
                        .as_u64()
                        .filter(|count| *count <= 20)
                        .ok_or_else(invalid)? as u8
                }
                _ => return Err(invalid()),
            }
        }
        let streamed = config.stream.as_ref().map_or(0, Vec::len) + config.reasoning.len();
        if streamed > MAX_CHUNKS || streamed as u64 * config.interval > MAX_STREAM_MS {
            return Err(invalid());
        }
        Ok(config)
    }

    pub fn prompt_rejections(&self) -> u8 {
        self.prompt_rejections
    }

    pub fn rewind_error(&self) -> Option<&str> {
        self.rewind_error.as_deref()
    }

    pub fn steer_failures(&self) -> u8 {
        self.steer_failures
    }

    pub fn has_response_sequence(&self) -> bool {
        !self.responses.is_empty()
    }

    pub fn set_prior_prompts(&mut self, count: usize) {
        self.cursor = count.min(self.responses.len());
    }

    pub fn advance(&mut self) {
        self.set_prior_prompts(self.cursor + 1);
    }

    pub(crate) fn reasoning(&self) -> Vec<String> {
        self.reasoning.clone()
    }

    pub(crate) fn stream_interval(&self) -> Duration {
        Duration::from_millis(self.interval)
    }

    pub(crate) fn output(
        &self,
        prompt: &str,
        model: Option<&str>,
    ) -> Option<(Vec<String>, Duration)> {
        if let Some(chunks) = &self.stream {
            return Some((chunks.clone(), Duration::from_millis(self.interval)));
        }
        if let Some(response) = self.responses.get(self.cursor).or(self.response.as_ref()) {
            return Some((vec![response.clone()], Duration::ZERO));
        }
        if let Some(markdown) = prompt.strip_prefix("Emit settled assistant image Markdown: ") {
            return Some((vec![markdown.to_owned()], Duration::ZERO));
        }
        if let Some(count) = stress_count(prompt, Some("coalesced")) {
            return Some((
                (0..count)
                    .map(|index| format!("stress-update-{index}"))
                    .collect(),
                Duration::ZERO,
            ));
        }
        let seconds = model_duration(model)?;
        let mut chunks: Vec<_> = (1..=seconds)
            .map(|index| format!("Synthetic stream step {index}. {STREAM_PARAGRAPH}\n\n"))
            .collect();
        if let Some(first) = chunks.first_mut() {
            first.insert_str(0, "## Cycle 1\n\n");
        }
        if let Some(last) = chunks.last_mut() {
            last.push_str(STREAM_END);
        }
        Some((chunks, Duration::from_secs(1)))
    }

    pub(crate) fn todo_stress(&self, prompt: &str) -> Option<usize> {
        if self.stream.is_some()
            || self
                .responses
                .get(self.cursor)
                .or(self.response.as_ref())
                .is_some()
        {
            return None;
        }
        stress_count(prompt, None)
    }

    pub(crate) fn tool_stress(&self, prompt: &str) -> Option<usize> {
        if self.stream.is_some()
            || self
                .responses
                .get(self.cursor)
                .or(self.response.as_ref())
                .is_some()
        {
            return None;
        }
        stress_count(prompt, Some("tool")).map(|count| count.min(120))
    }
}

// Timed streams exercise reading position while a single reply grows beyond a viewport.
const STREAM_PARAGRAPH: &str = concat!(
    "The fixture is still writing this reply. Each new paragraph ",
    "extends the same assistant message while the earlier text remains in the conversation. ",
    "That gives a reader enough text to scroll back and revisit a previous paragraph. The next ",
    "paragraph will extend the reply again, so the chat can keep rendering new text while the ",
    "reader is looking elsewhere in the same turn.",
);

pub(crate) const OVERVIEW_STREAM: &str = "tool-overview-stream";

pub(crate) fn file_payload(prompt: &str) -> Option<[crate::ProviderEvent; 2]> {
    let bytes = prompt
        .strip_prefix("emit ")?
        .strip_suffix(" byte file agent stream payload")?
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)?
        .min(1_000_000);
    let line = "Example file contents.\n";
    let mut content = line.repeat(bytes.div_ceil(line.len()));
    content.truncate(bytes);
    Some([
        crate::ProviderEvent::Native {
            kind: "mock_file".into(),
            payload: serde_json::json!({
                "callId":format!("mock-file:{}", uuid::Uuid::new_v4()),
                "status":"completed", "content":content
            }),
        },
        crate::ProviderEvent::Native {
            kind: crate::PROVIDER_USAGE_EVENT.into(),
            payload: serde_json::json!({
                "provider":"mock", "totalScope":"run",
                "last":{"inputTokens":1, "outputTokens":bytes},
                "contextWindowUsedTokens":bytes, "contextWindowMaxTokens":128_000
            }),
        },
    ])
}

pub(crate) fn large_diff(prompt: &str) -> Option<crate::ProviderEvent> {
    let bytes = prompt
        .strip_prefix("emit ")?
        .strip_suffix(" byte large diff agent stream update")?
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=1_048_576).contains(n))?;
    let line = "+A synthetic line of a changed file.\n";
    let mut diff = line.repeat(bytes.div_ceil(line.len()));
    diff.truncate(bytes);
    Some(crate::ProviderEvent::Native {
        kind: "mock_diff".to_owned(),
        payload: serde_json::json!({
            "callId": format!("mock-diff:{}", uuid::Uuid::new_v4()),
            "status": "completed",
            "unifiedDiff": format!("diff --git a/src/large-diff.ts b/src/large-diff.ts\n{diff}"),
        }),
    })
}

pub(crate) fn overview_stream() -> Vec<crate::ProviderEvent> {
    use crate::ProviderEvent;
    use serde_json::json;
    let mut events = vec![
        ProviderEvent::TextDelta {
            text: (1..=7)
                .map(|n| format!("### Observation {n}\n\n{STREAM_PARAGRAPH}\n\n"))
                .collect(),
        },
        ProviderEvent::ReasoningDelta {
            text: "I'll read the scroll container and look for the call sites that move it.".into(),
        },
    ];
    let key = uuid::Uuid::new_v4();
    for (index, shape) in ["read", "search", "edit", "shell"].into_iter().enumerate() {
        for status in ["running", "completed"] {
            events.push(ProviderEvent::Native {
                kind: "mock_overview_tool".into(),
                payload: json!({"callId":format!("mock-overview:{key}:{index}"),"shape":shape,"status":status}),
            });
        }
    }
    events.push(ProviderEvent::TextDelta {
        text: format!("The synthetic tool run is complete.\n\n{STREAM_PARAGRAPH}\n\n{STREAM_END}"),
    });
    events
}

fn model_duration(model: Option<&str>) -> Option<u32> {
    match model {
        Some("ten-second-stream" | "max-only-thinking-stream") => Some(10),
        Some("one-minute-stream") => Some(60),
        _ => None,
    }
}

/// Generate one tick at a time so an interrupted long stream never allocates
/// the remainder of its transcript.
pub(crate) struct PacedStream {
    tokens: std::iter::Cycle<std::vec::IntoIter<String>>,
    tick: u32,
    ticks: u32,
    pub interval: Duration,
}

impl PacedStream {
    pub(crate) fn new(model: Option<&str>) -> Option<Self> {
        let (ticks, interval) = match model? {
            "bursty-stream" => (60_000_u32.div_ceil(90), 90),
            "thirty-minute-stream" => (1_800_000 / 50, 50),
            _ => return None,
        };
        Some(Self {
            tokens: chunks(&format!("{STREAM_PARAGRAPH}\n\n"))
                .into_iter()
                .cycle(),
            tick: 0,
            ticks,
            interval: Duration::from_millis(interval),
        })
    }

    pub(crate) fn fill(&mut self, output: &mut std::collections::VecDeque<String>) -> bool {
        self.tick += 1;
        let count = if self.interval == Duration::from_millis(90) {
            // Reproduce the pinned load provider's deterministic 1-40 token bursts.
            let mut hash = self.tick.wrapping_mul(2_654_435_761);
            hash = (hash ^ (hash >> 15)).wrapping_mul(2_246_822_519);
            1 + ((hash ^ (hash >> 13)) % 40) as usize
        } else {
            1
        };
        output.extend(self.tokens.by_ref().take(count));
        if self.tick == self.ticks {
            output.push_back(STREAM_END.into());
        }
        self.tick < self.ticks
    }
}

pub(crate) fn submission_reply_count(prompt: &str) -> usize {
    prompt
        .strip_prefix("Emit ")
        .and_then(|text| text.strip_suffix(" assistant messages before synthetic user message."))
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| (1..=256).contains(n))
        .unwrap_or(0)
}

pub(crate) fn submission_tool(prompt: &str) -> Option<(&'static str, Option<&'static str>)> {
    match prompt {
        "Inspect the scroll container" => Some(("read-and-burst", None)),
        _ if prompt.starts_with("Make the fix and run the burst script.\n") => {
            Some(("edit-and-burst", None))
        }
        "Hold this submission." => Some((
            "read",
            Some("I'll take a look at the scroll anchor behavior you described.\n\n"),
        )),
        "End the snapshot at a tool call." => Some(("read", None)),
        "Replay a claude-shaped foreground shell tool call while the user steers this turn." => {
            Some(("claude-shell", None))
        }
        "Replay a codex-shaped foreground shell tool call while the user steers this turn." => {
            Some(("codex-shell", None))
        }
        _ => None,
    }
}

pub(crate) fn quiet_tool_duration(prompt: &str) -> Option<Duration> {
    let prompt = prompt.strip_prefix("Please ").unwrap_or(prompt);
    let (verb, rest) = prompt.split_once(' ')?;
    if !verb.eq_ignore_ascii_case("hold") {
        return None;
    }
    let ms = rest
        .strip_prefix("a running shell tool call for ")?
        .strip_suffix("ms.")?
        .parse::<u64>()
        .ok()?;
    (1..=600_000)
        .contains(&ms)
        .then(|| Duration::from_millis(ms))
}

pub(crate) fn background_shell_duration(prompt: &str) -> Option<u64> {
    let ms = prompt
        .strip_prefix("Please start a background shell command for ")?
        .strip_suffix("ms.")?
        .parse::<u64>()
        .ok()?;
    (1..=120_000).contains(&ms).then_some(ms)
}

fn stress_count(prompt: &str, mode: Option<&str>) -> Option<usize> {
    let words: Vec<_> = prompt.split_ascii_whitespace().collect();
    words
        .windows(if mode.is_some() { 6 } else { 5 })
        .find_map(|window| {
            let (emit, count, agent, stream, updates) = match window {
                [emit, count, actual_mode, agent, stream, updates]
                    if mode.is_some_and(|expected| actual_mode.eq_ignore_ascii_case(expected)) =>
                {
                    (emit, count, agent, stream, updates)
                }
                [emit, count, agent, stream, updates] => (emit, count, agent, stream, updates),
                _ => return None,
            };
            [
                (*emit, "emit"),
                (*agent, "agent"),
                (*stream, "stream"),
                (*updates, "updates"),
            ]
            .iter()
            .all(|(word, expected)| word.eq_ignore_ascii_case(expected))
            .then(|| {
                count
                    .parse::<usize>()
                    .ok()
                    .filter(|count| *count > 0)
                    .map(|count| count.min(5_000))
            })
            .flatten()
        })
}

fn chunks(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut unread = text;
    while !unread.is_empty() {
        let word = unread.trim_start_matches(char::is_whitespace);
        let leading = unread.len() - word.len();
        let end = word.find(char::is_whitespace).unwrap_or(word.len());
        if word[..end].chars().count() <= 5 {
            result.push(unread[..leading + end].to_owned());
        } else {
            let mut previous = 0;
            for (index, (offset, _)) in word[..end].char_indices().enumerate() {
                if index > 0 && index % 4 == 0 {
                    result.push(if previous == 0 {
                        unread[..leading + offset].to_owned()
                    } else {
                        word[previous..offset].to_owned()
                    });
                    previous = offset;
                }
            }
            result.push(word[previous..end].to_owned());
        }
        unread = &unread[leading + end..];
    }
    result
}

/// Models available only when the host enables a deterministic mock adapter.
pub struct MockModel {
    pub id: &'static str,
    pub label: &'static str,
    pub thinking: &'static [&'static str],
    pub aliases: &'static [&'static str],
    pub seconds: u64,
}

const LEVELS: &[&str] = &["low", "medium", "high"];
pub const MOCK_MODELS: &[MockModel] = &[
    MockModel {
        id: "five-minute-stream",
        label: "Five minute stream",
        thinking: LEVELS,
        aliases: &["legacy-five-minute-stream"],
        seconds: 300,
    },
    MockModel {
        id: "one-minute-stream",
        label: "One minute stream",
        thinking: &[],
        aliases: &[],
        seconds: 60,
    },
    MockModel {
        id: "bursty-stream",
        label: "Bursty stream",
        thinking: &[],
        aliases: &[],
        seconds: 60,
    },
    MockModel {
        id: "thirty-minute-stream",
        label: "Thirty minute stream",
        thinking: &[],
        aliases: &[],
        seconds: 1800,
    },
    MockModel {
        id: "ten-second-stream",
        label: "Ten second stream",
        thinking: LEVELS,
        aliases: &[],
        seconds: 10,
    },
    MockModel {
        id: OVERVIEW_STREAM,
        label: "Tool overview stream",
        thinking: &[],
        aliases: &[],
        seconds: 10,
    },
    MockModel {
        id: "max-only-thinking-stream",
        label: "Max-only thinking stream",
        thinking: &["max"],
        aliases: &[],
        seconds: 10,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn explicit_chunks_keep_markdown_boundaries_and_respect_duration_limit() {
        let scripted = BTreeMap::from([
            (STREAM_CHUNKS.to_owned(), json!(["`", "``\n\nDone"])),
            (INTERVAL.to_owned(), json!(1000)),
            (REASONING.to_owned(), json!("Check the closing fence.")),
        ]);
        let fixture = MockFixture::parse(&scripted).unwrap();
        assert_eq!(
            fixture.output("prompt", None),
            Some((
                vec!["`".into(), "``\n\nDone".into()],
                Duration::from_secs(1)
            ))
        );
        assert_eq!(fixture.reasoning(), ["Check the closing fence."]);

        let too_long = BTreeMap::from([
            (STREAM_CHUNKS.to_owned(), json!(vec!["word"; 121])),
            (INTERVAL.to_owned(), json!(1000)),
        ]);
        assert!(MockFixture::parse(&too_long).is_err());

        let mut conflicting = scripted;
        conflicting.insert(STREAM.to_owned(), json!("other reply"));
        assert!(MockFixture::parse(&conflicting).is_err());
    }
}
