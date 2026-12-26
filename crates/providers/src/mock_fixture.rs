use crate::{ProviderError, ProviderEvent};
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

const RESPONSE: &str = "mockAssistantResponse";
const RESPONSES: &str = "mockAssistantResponses";
const STREAM: &str = "mockStreamingAssistantResponse";
const INTERVAL: &str = "mockStreamingAssistantIntervalMs";
const MAX_BYTES: usize = 256 * 1024;
const MAX_RESPONSES: usize = 100;
const MAX_CHUNKS: usize = 16_384;
const DEFAULT_INTERVAL: u64 = 20;
const MAX_STREAM_MS: u64 = 120_000;

#[derive(Clone, Default)]
pub struct MockFixture {
    response: Option<String>,
    responses: Vec<String>,
    stream: Option<Vec<String>>,
    interval: u64,
    cursor: usize,
}

fn invalid() -> ProviderError {
    ProviderError::Protocol("invalid mock fixture options".into())
}

impl MockFixture {
    pub fn supports_key(key: &str) -> bool {
        matches!(key, RESPONSE | RESPONSES | STREAM | INTERVAL)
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
                STREAM => config.stream = Some(chunks(&text(value)?)),
                INTERVAL => {
                    config.interval = value
                        .as_u64()
                        .filter(|ms| (1..=1000).contains(ms))
                        .ok_or_else(invalid)?
                }
                _ => return Err(invalid()),
            }
        }
        if config.stream.as_ref().is_some_and(|chunks| {
            chunks.len() > MAX_CHUNKS || chunks.len() as u64 * config.interval > MAX_STREAM_MS
        }) {
            return Err(invalid());
        }
        Ok(config)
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

    pub(crate) fn has_custom_output(&self, prompt: &str) -> bool {
        self.stream.is_some()
            || self.response.is_some()
            || self.responses.get(self.cursor).is_some()
            || coalesced_stress(prompt).is_some()
    }

    pub(crate) fn events(&self, prompt: &str, fallback: String) -> (Vec<ProviderEvent>, Duration) {
        let (chunks, delay) = if let Some(chunks) = &self.stream {
            (chunks.clone(), Duration::from_millis(self.interval))
        } else if let Some(count) = coalesced_stress(prompt)
            && self.responses.get(self.cursor).is_none()
            && self.response.is_none()
        {
            (
                (0..count)
                    .map(|index| format!("stress-update-{index}"))
                    .collect(),
                Duration::ZERO,
            )
        } else {
            (
                vec![
                    self.responses
                        .get(self.cursor)
                        .or(self.response.as_ref())
                        .cloned()
                        .unwrap_or(fallback),
                ],
                Duration::ZERO,
            )
        };
        let events = chunks
            .into_iter()
            .filter(|text| !text.is_empty())
            .map(|text| ProviderEvent::TextDelta { text })
            .chain(std::iter::once(ProviderEvent::Completed))
            .collect();
        (events, delay)
    }
}

fn coalesced_stress(prompt: &str) -> Option<usize> {
    let words: Vec<_> = prompt.split_ascii_whitespace().collect();
    words.windows(6).find_map(|window| {
        let [emit, count, coalesced, agent, stream, updates] = window else {
            return None;
        };
        [
            (*emit, "emit"),
            (*coalesced, "coalesced"),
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
