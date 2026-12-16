use crate::{LaunchRequest, ProviderError};
use serde_json::{Value, json};

pub(crate) enum Control {
    Model,
    Mode,
    Thinking,
}

impl Control {
    fn category(&self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Mode => "mode",
            Self::Thinking => "thought_level",
        }
    }
    fn description(&self) -> &'static str {
        match self {
            Self::Model => "ACP model selection",
            Self::Mode => "ACP mode selection",
            Self::Thinking => "ACP thinking selection",
        }
    }
}

pub(crate) struct Selection {
    state: Value,
    index: usize,
    pending: Option<Pending>,
}

struct Pending {
    id: u64,
    control: Control,
    value: String,
    config_id: Option<String>,
}

impl Selection {
    pub(crate) fn new(state: &Value) -> Self {
        Self {
            state: state.clone(),
            index: 0,
            pending: None,
        }
    }

    pub(crate) fn next(
        &mut self,
        request: &LaunchRequest,
        session: &str,
    ) -> Result<Option<(u64, &'static str, Value)>, ProviderError> {
        while self.index < 3 {
            let index = self.index;
            self.index += 1;
            let (control, value) = match index {
                0 => (Control::Model, &request.model),
                1 => (Control::Mode, &request.acp_mode),
                _ => (Control::Thinking, &request.thinking_option_id),
            };
            let Some(value) = value else {
                continue;
            };
            if !valid(value) {
                return Err(ProviderError::Protocol(format!(
                    "Invalid {} value",
                    control.description()
                )));
            }
            let id = [3, 7, 8][index];
            let wire = match &control {
                Control::Model => legacy(
                    &self.state["models"],
                    "availableModels",
                    "modelId",
                    "currentModelId",
                    value,
                )
                .map(|current| {
                    (
                        "session/set_model",
                        json!({"sessionId":session,"modelId":value}),
                        current,
                    )
                }),
                Control::Mode => legacy(
                    &self.state["modes"],
                    "availableModes",
                    "id",
                    "currentModeId",
                    value,
                )
                .map(|current| {
                    (
                        "session/set_mode",
                        json!({"sessionId":session,"modeId":value}),
                        current,
                    )
                }),
                Control::Thinking => None,
            };
            let (method, params, config_id, current) = if let Some((method, params, current)) = wire
            {
                (method, params, None, current)
            } else if let Some(option) =
                selector(&self.state["configOptions"], control.category(), value)
            {
                let config_id = option["id"]
                    .as_str()
                    .filter(|id| valid(id))
                    .ok_or_else(|| {
                        ProviderError::Protocol("ACP selector has no valid ID".into())
                    })?;
                (
                    "session/set_config_option",
                    json!({"sessionId":session,"configId":config_id,"value":value}),
                    Some(config_id.to_owned()),
                    option["currentValue"].as_str() == Some(value),
                )
            } else if matches!(control, Control::Model) && request.acp_allow_unadvertised_model {
                (
                    "session/set_model",
                    json!({"sessionId":session,"modelId":value}),
                    None,
                    false,
                )
            } else {
                return Err(ProviderError::Unsupported(control.description()));
            };
            if current {
                continue;
            }
            self.pending = Some(Pending {
                id,
                control,
                value: value.clone(),
                config_id,
            });
            return Ok(Some((id, method, params)));
        }
        Ok(None)
    }

    pub(crate) fn accept(&mut self, id: u64, response: &Value) -> Result<bool, ProviderError> {
        let Some(pending) = self.pending.take_if(|pending| pending.id == id) else {
            return Ok(false);
        };
        if !response.is_object() && !(response.is_null() && pending.config_id.is_none()) {
            return Err(ProviderError::Protocol(format!(
                "{} returned an invalid result",
                pending.control.description()
            )));
        }
        if let Some(options) = response.get("configOptions") {
            let options = options.as_array().ok_or_else(|| {
                ProviderError::Protocol("ACP returned malformed configuration options".into())
            })?;
            if let Some(id) = pending.config_id
                && !options
                    .iter()
                    .any(|opt| opt["id"] == id && opt["currentValue"] == pending.value)
            {
                return Err(ProviderError::Protocol(format!(
                    "Provider did not apply {}",
                    pending.control.description()
                )));
            }
            self.state["configOptions"] = Value::Array(options.clone());
        } else if pending.config_id.is_some() {
            return Err(ProviderError::Protocol(format!(
                "Provider did not confirm {}",
                pending.control.description()
            )));
        }
        Ok(true)
    }
}

fn valid(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

fn legacy(state: &Value, available: &str, id: &str, current: &str, value: &str) -> Option<bool> {
    let current = state[current].as_str() == Some(value);
    let exists = state[available]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item[id] == value));
    (current || exists).then_some(current)
}

/// Resolve the model selector shared by catalog discovery and launch.
pub fn acp_model_selector(options: &Value) -> Option<&Value> {
    let models = options
        .as_array()?
        .iter()
        .filter(|option| option["category"] == "model");
    // fx places Provider and speed controls in the same ACP category as Model.
    // The canonical ID wins even when another control accepts the same value.
    models
        .clone()
        .find(|option| option["id"] == "model")
        .or_else(|| models.clone().find(|option| option["type"] == "select"))
        .filter(|option| option["type"] == "select")
}

fn choices(option: &Value) -> impl Iterator<Item = &str> {
    option["options"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|item| {
            item["options"]
                .as_array()
                .map_or_else(|| std::slice::from_ref(item), Vec::as_slice)
        })
        .filter_map(|item| item["value"].as_str())
}

fn accepts(option: &Value, value: &str) -> bool {
    option["currentValue"] == value || choices(option).any(|choice| choice == value)
}

/// Prefer effort levels in the catalog, while retaining stored toggles at launch.
pub fn acp_thinking_selector<'a>(options: &'a Value, value: Option<&str>) -> Option<&'a Value> {
    let mut candidates = options.as_array()?.iter().filter(|option| {
        option["category"] == "thought_level"
            && option["type"] == "select"
            && value.is_none_or(|value| accepts(option, value))
    });
    // Some ACP peers publish a string toggle and richer effort choices separately.
    candidates
        .clone()
        .find(|option| choices(option).any(|value| !matches!(value, "true" | "false")))
        .or_else(|| candidates.next())
}

fn selector<'a>(options: &'a Value, category: &str, value: &str) -> Option<&'a Value> {
    match category {
        "model" => acp_model_selector(options).filter(|option| accepts(option, value)),
        "thought_level" => acp_thinking_selector(options, Some(value)),
        _ => options.as_array()?.iter().find(|option| {
            option["category"] == category && option["type"] == "select" && accepts(option, value)
        }),
    }
}
