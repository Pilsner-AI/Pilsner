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

fn cost(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|cost| cost.is_finite() && *cost >= 0.0)
}

pub(crate) fn acp(
    update: &Value,
    session: &str,
    previous: Option<&ProviderUsage>,
) -> Option<ProviderUsage> {
    let previous = previous.filter(|sample| {
        sample.provider == Provider::Acp && sample.session_id.as_deref() == Some(session)
    });
    let used = match update.get("used") {
        Some(_) => Some(count(update, &["used"])?),
        None => previous.and_then(|sample| sample.context_window_used_tokens),
    };
    let size = match update.get("size") {
        Some(_) => Some(count(update, &["size"]).filter(|size| *size > 0)?),
        None => previous.and_then(|sample| sample.context_window_max_tokens),
    };
    let prior_cost = previous.and_then(|sample| sample.total_cost_usd);
    let total_cost_usd = match update.get("cost").filter(|value| !value.is_null()) {
        Some(value) => {
            let currency = value["currency"].as_str()?;
            let amount = cost(&value["amount"])?;
            // ACP reports cumulative session cost, so never add reports together.
            (currency == "USD").then(|| prior_cost.map_or(amount, |prior| prior.max(amount)))
        }
        None => prior_cost,
    };
    if used.is_none() && size.is_none() && total_cost_usd.is_none() {
        return None;
    }
    Some(ProviderUsage {
        provider: Provider::Acp,
        session_id: Some(session.to_owned()),
        turn_id: None,
        last: None,
        total: None,
        total_scope: UsageScope::Thread,
        context_window_max_tokens: size,
        context_window_used_tokens: used,
        total_cost_usd,
    })
}

pub(crate) fn pi_tokens(value: &Value) -> Option<TokenUsage> {
    let usage = TokenUsage {
        input_tokens: count(value, &["input"]),
        cached_input_tokens: count(value, &["cacheRead"]),
        cache_write_input_tokens: count(value, &["cacheWrite"]),
        output_tokens: count(value, &["output"]),
        total_tokens: count(value, &["totalTokens", "total"]),
        ..TokenUsage::default()
    };
    (usage != TokenUsage::default()).then_some(usage)
}

pub(crate) fn pi(
    provider: Provider,
    session: Option<&str>,
    stats: &Value,
    last: Option<TokenUsage>,
) -> Option<ProviderUsage> {
    let total = pi_tokens(&stats["tokens"]);
    let capacity = count(&stats["contextUsage"], &["contextWindow"]).filter(|n| *n > 0);
    let used = count(&stats["contextUsage"], &["tokens"]);
    let total_cost_usd = cost(&stats["cost"]);
    if total.is_none()
        && last.is_none()
        && capacity.is_none()
        && used.is_none()
        && total_cost_usd.is_none()
    {
        return None;
    }
    Some(ProviderUsage {
        provider,
        session_id: session.map(str::to_owned),
        turn_id: None,
        last,
        total,
        total_scope: UsageScope::Thread,
        context_window_max_tokens: capacity,
        context_window_used_tokens: used,
        total_cost_usd,
    })
}

pub(crate) fn opencode(
    part: &Value,
    session: Option<&str>,
    run_cost: Option<f64>,
) -> Option<ProviderUsage> {
    let tokens = &part["tokens"];
    let mut last = TokenUsage {
        input_tokens: count(tokens, &["input"]),
        cached_input_tokens: count(&tokens["cache"], &["read"]),
        cache_write_input_tokens: count(&tokens["cache"], &["write"]),
        output_tokens: count(tokens, &["output"]),
        reasoning_output_tokens: count(tokens, &["reasoning"]),
        total_tokens: None,
    };
    let context_window_used_tokens = [
        last.input_tokens,
        last.output_tokens,
        last.reasoning_output_tokens,
        last.cached_input_tokens,
        last.cache_write_input_tokens,
    ]
    .into_iter()
    .flatten()
    .sum::<u64>();
    let context_window_used_tokens = (context_window_used_tokens > 0
        && context_window_used_tokens <= MAX_SAFE_TOKENS)
        .then_some(context_window_used_tokens);
    last.total_tokens = count(tokens, &["total"]).or(context_window_used_tokens);
    let last = (last != TokenUsage::default()).then_some(last);
    if last.is_none() && run_cost.is_none() {
        return None;
    }
    Some(ProviderUsage {
        provider: Provider::OpenCode,
        session_id: session.map(str::to_owned),
        turn_id: None,
        last,
        total: None,
        total_scope: UsageScope::Run,
        context_window_max_tokens: None,
        context_window_used_tokens,
        total_cost_usd: run_cost,
    })
}

pub(crate) fn opencode_cost(part: &Value) -> Option<f64> {
    cost(&part["cost"])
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

pub(crate) struct MuseUsage {
    snapshot: ProviderUsage,
}

impl MuseUsage {
    pub(crate) fn new(session: &str, turn: &str) -> Self {
        Self {
            snapshot: ProviderUsage {
                provider: Provider::Muse,
                session_id: Some(session.into()),
                turn_id: Some(turn.into()),
                total_scope: UsageScope::Thread,
                last: None,
                total: None,
                context_window_max_tokens: None,
                context_window_used_tokens: None,
                total_cost_usd: None,
            },
        }
    }

    pub(crate) fn update(&mut self, method: &str, params: &Value) -> Option<ProviderEvent> {
        let mut sample = self.snapshot.clone();
        match method {
            "session/tokenUsage" => {
                let cumulative = &params["cumulative"];
                let total = muse_tokens(cumulative, cumulative)?;
                if let Some(previous) = sample.total.as_ref()
                    && (total.input_tokens < previous.input_tokens
                        || total.output_tokens < previous.output_tokens
                        || total.total_tokens < previous.total_tokens)
                {
                    return None;
                }
                sample.total = Some(total);
                sample.last = muse_tokens(params, &params["usage"]);
                let cumulative_cost = &cumulative["cost"];
                sample.total_cost_usd = (cumulative_cost["partial"] == false)
                    .then(|| cost(&cumulative_cost["usd"]))
                    .flatten();
            }
            "session/contextUsage" => {
                let used = count(params, &["usedTokens"])?;
                let max = match params.get("windowTokens") {
                    Some(_) => Some(count(params, &["windowTokens"]).filter(|n| *n > 0)?),
                    None => None,
                };
                sample.context_window_used_tokens = Some(used);
                sample.context_window_max_tokens = max;
            }
            _ => return None,
        }
        if sample == self.snapshot {
            return None;
        }
        self.snapshot = sample;
        Some(ProviderEvent::Native {
            kind: PROVIDER_USAGE_EVENT.into(),
            payload: serde_json::json!(self.snapshot),
        })
    }
}

// Raw input and cache counters follow provider-specific conventions. The
// counted-once prompt and total values already reflect the server's convention.
fn muse_tokens(counted: &Value, raw: &Value) -> Option<TokenUsage> {
    let input = count(counted, &["promptTokens"])?;
    let output = count(raw, &["outputTokens"])?;
    let total = match counted.get("totalTokens") {
        Some(_) => count(counted, &["totalTokens"])?,
        None => (input + output <= MAX_SAFE_TOKENS).then_some(input + output)?,
    };
    Some(TokenUsage {
        input_tokens: Some(input),
        cached_input_tokens: count(raw, &["cacheReadTokens", "cachedTokens"]),
        cache_write_input_tokens: count(raw, &["cacheWriteTokens"]),
        output_tokens: Some(output),
        reasoning_output_tokens: count(raw, &["reasoningTokens"]),
        total_tokens: Some(total),
    })
}
