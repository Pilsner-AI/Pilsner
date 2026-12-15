use crate::{Provider, ProviderEvent};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROVIDER_USAGE_EVENT: &str = "provider.usage";
const MAX_SAFE_TOKENS: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageScope {
    Thread,
    Run,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsage {
    pub provider: Provider,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub total_scope: UsageScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<TokenUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<TokenUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window_max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window_used_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_cost_usd: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
}

impl ProviderEvent {
    /// Decode a normalized snapshot without interpreting raw provider events.
    pub fn usage(&self) -> Option<ProviderUsage> {
        match self {
            Self::Native { kind, payload } if kind == PROVIDER_USAGE_EVENT => {
                serde_json::from_value(payload.clone()).ok()
            }
            _ => None,
        }
    }
}

fn count(value: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| value[*key].as_u64().filter(|n| *n <= MAX_SAFE_TOKENS))
}

fn codex_tokens(value: &Value) -> Option<TokenUsage> {
    let usage = TokenUsage {
        input_tokens: count(value, &["inputTokens", "input_tokens"]),
        cached_input_tokens: count(value, &["cachedInputTokens", "cached_input_tokens"]),
        output_tokens: count(value, &["outputTokens", "output_tokens"]),
        reasoning_output_tokens: count(
            value,
            &["reasoningOutputTokens", "reasoning_output_tokens"],
        ),
        total_tokens: count(value, &["totalTokens", "total_tokens"]),
        ..TokenUsage::default()
    };
    (usage != TokenUsage::default()).then_some(usage)
}

pub(crate) fn codex(params: &Value, session: &str, turn: Option<&str>) -> Option<ProviderUsage> {
    if params
        .get("threadId")
        .is_some_and(|id| id.as_str() != Some(session))
    {
        return None;
    }
    if let Some(id) = params.get("turnId") {
        let id = id.as_str().filter(|id| !id.is_empty())?;
        if turn.is_some_and(|turn| turn != id) {
            return None;
        }
    }
    let usage = params.get("tokenUsage")?;
    let last = codex_tokens(&usage["last"]);
    let total = codex_tokens(&usage["total"]);
    let context_window_max_tokens =
        count(usage, &["modelContextWindow", "model_context_window"]).filter(|n| *n > 0);
    let context_window_used_tokens = last.as_ref().and_then(|sample| sample.total_tokens);
    if last.is_none() && total.is_none() && context_window_max_tokens.is_none() {
        return None;
    }
    Some(ProviderUsage {
        provider: Provider::Codex,
        session_id: Some(session.into()),
        turn_id: params["turnId"].as_str().or(turn).map(str::to_owned),
        total_scope: UsageScope::Thread,
        last,
        total,
        context_window_max_tokens,
        context_window_used_tokens,
        total_cost_usd: None,
    })
}

fn claude_tokens(value: &Value) -> Option<TokenUsage> {
    let mut usage = TokenUsage {
        input_tokens: count(value, &["input_tokens"]),
        cached_input_tokens: count(value, &["cache_read_input_tokens"]),
        cache_write_input_tokens: count(value, &["cache_creation_input_tokens"]),
        output_tokens: count(value, &["output_tokens"]),
        ..TokenUsage::default()
    };
    if usage == TokenUsage::default() {
        return None;
    }
    // Claude separates cache reads and writes from uncached input.
    if let (Some(input), Some(output)) = (usage.input_tokens, usage.output_tokens) {
        usage.total_tokens = Some(
            input
                + output
                + usage.cached_input_tokens.unwrap_or(0)
                + usage.cache_write_input_tokens.unwrap_or(0),
        )
        .filter(|n| *n <= MAX_SAFE_TOKENS);
    }
    Some(usage)
}

pub(crate) fn claude(
    frame: &Value,
    session: Option<&str>,
    model: Option<&str>,
) -> Option<ProviderUsage> {
    let usage = &frame["usage"];
    let total = claude_tokens(usage);
    let last = usage["iterations"]
        .as_array()
        .and_then(|values| values.iter().rev().find_map(claude_tokens));
    let context_window_max_tokens = frame["modelUsage"]
        .as_object()
        .and_then(|models| {
            model.and_then(|model| models.get(model)).or_else(|| {
                (models.len() == 1)
                    .then(|| models.values().next())
                    .flatten()
            })
        })
        .and_then(|entry| count(entry, &["contextWindow"]))
        .filter(|n| *n > 0);
    let context_window_used_tokens = last.as_ref().and_then(|sample| sample.total_tokens);
    let total_cost_usd = frame["total_cost_usd"]
        .as_f64()
        .filter(|cost| cost.is_finite() && *cost >= 0.0);
    if total.is_none()
        && last.is_none()
        && context_window_max_tokens.is_none()
        && total_cost_usd.is_none()
    {
        return None;
    }
    Some(ProviderUsage {
        provider: Provider::Claude,
        session_id: session.map(str::to_owned),
        turn_id: None,
        total_scope: UsageScope::Run,
        last,
        total,
        context_window_max_tokens,
        context_window_used_tokens,
        total_cost_usd,
    })
}
