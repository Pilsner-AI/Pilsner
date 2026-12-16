use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalActivityState {
    Idle,
    Working,
    Attention,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalActivityAttentionReason {
    Finished,
    NeedsInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalActivity {
    pub state: TerminalActivityState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<TerminalActivityAttentionReason>,
    pub changed_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalActivityUpdate {
    pub terminal_id: String,
    pub activity: Option<TerminalActivity>,
}

pub(crate) fn transition(
    current: Option<TerminalActivity>,
    report: TerminalActivityState,
) -> (
    TerminalActivityState,
    Option<TerminalActivityAttentionReason>,
) {
    use TerminalActivityAttentionReason::{Finished, NeedsInput};
    use TerminalActivityState::{Attention, Idle, Working};
    match report {
        Idle if current.is_some_and(|value| {
            value.state == Working || value.attention_reason == Some(Finished)
        }) =>
        {
            (Idle, Some(Finished))
        }
        Attention => (Idle, Some(NeedsInput)),
        state => (state, None),
    }
}

pub(crate) fn changed_at() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}
