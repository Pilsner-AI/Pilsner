use crate::{AcpDialect, LaunchRequest, Provider, ProviderError};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) enum Control {
    Model,
    Mode,
    Thinking,
    Boolean,
    GooseProvider,
}

impl Control {
    fn category(&self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Mode => "mode",
            Self::Thinking => "thought_level",
            Self::GooseProvider => "model",
            Self::Boolean => unreachable!("boolean settings have explicit IDs"),
        }
    }
    fn description(&self) -> &'static str {
        match self {
            Self::Model => "ACP model selection",
            Self::Mode => "ACP mode selection",
            Self::Thinking => "ACP thinking selection",
            Self::Boolean => "ACP boolean option",
            Self::GooseProvider => "Goose provider selection",
        }
    }
}

pub(crate) struct Selection {
    state: Value,
    index: usize,
    pending: Option<Pending>,
    boolean_done: BTreeSet<String>,
    goose: GooseSelection,
    confirmed: Vec<(String, String)>,
}

#[derive(Default)]
enum GooseSelection {
    #[default]
    Unchecked,
    Inventory {
        provider: String,
        model: String,
    },
    Provider {
        provider: String,
        model: String,
    },
    Model {
        model: String,
    },
    Done,
    Native,
}

const GOOSE_INVENTORY_ID: u64 = 30;
const GOOSE_PROVIDER_ID: u64 = 31;
const GOOSE_MODEL_ID: u64 = 32;
type Wire = (u64, &'static str, Value);

struct Pending {
    id: u64,
    control: Control,
    value: Value,
    config_id: Option<String>,
    strict: bool,
}

impl Selection {
    pub(crate) fn new(state: &Value) -> Self {
        Self {
            state: state.clone(),
            index: 0,
            pending: None,
            boolean_done: BTreeSet::new(),
            goose: GooseSelection::default(),
            confirmed: Vec::new(),
        }
    }

    pub(crate) fn next(
        &mut self,
        request: &LaunchRequest,
        session: &str,
    ) -> Result<Option<(u64, &'static str, Value)>, ProviderError> {
        if let Some(setting) = self.next_boolean(request, session)? {
            return Ok(Some(setting));
        }
        if request.acp_dialect == AcpDialect::Goose
            && let Some(setting) = self.next_goose(request.model.as_deref(), session)?
        {
            return Ok(Some(setting));
        }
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
            let hermes_mode =
                request.acp_dialect == AcpDialect::Hermes && matches!(control, Control::Mode);
            let value = if hermes_mode {
                self.hermes_mode(value)
            } else {
                value.as_str()
            };
            if hermes_mode
                && named_selector(&self.state["configOptions"], "edit_approval_policy")?
                    .is_some_and(|option| accepts(option, value))
            {
                let value = value.to_owned();
                if let Some(setting) =
                    self.strict_config(id, control, "edit_approval_policy", &value, session)?
                {
                    return Ok(Some(setting));
                }
                continue;
            }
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
                Control::Boolean | Control::GooseProvider => {
                    unreachable!("handled before standard controls")
                }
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
                value: json!(value),
                config_id,
                strict: false,
            });
            return Ok(Some((id, method, params)));
        }
        for (id, expected) in &request.acp_boolean_options {
            if boolean_state(&self.state["configOptions"], id)? != *expected {
                return Err(ProviderError::Protocol(
                    "ACP changed a requested boolean option during setup".into(),
                ));
            }
        }
        for (id, value) in &self.confirmed {
            if named_selector(&self.state["configOptions"], id)?
                .is_none_or(|option| option["currentValue"] != *value)
            {
                return Err(ProviderError::Protocol(
                    "ACP changed a confirmed setting during setup".into(),
                ));
            }
        }
        Ok(None)
    }

    fn next_goose(
        &mut self,
        requested: Option<&str>,
        session: &str,
    ) -> Result<Option<Wire>, ProviderError> {
        loop {
            match std::mem::take(&mut self.goose) {
                GooseSelection::Unchecked => {
                    let Some((provider, model)) = requested
                        .and_then(|value| value.split_once('/'))
                        .filter(|(provider, model)| !provider.is_empty() && !model.is_empty())
                    else {
                        self.goose = GooseSelection::Native;
                        return Ok(None);
                    };
                    if !valid(provider)
                        || !valid(model)
                        || requested.is_some_and(|value| !valid(value))
                        || provider.trim() != provider
                        || model.trim() != model
                    {
                        return Err(ProviderError::Protocol("Invalid Goose model ID".into()));
                    }
                    self.goose = GooseSelection::Inventory {
                        provider: provider.into(),
                        model: model.into(),
                    };
                    return Ok(Some((
                        GOOSE_INVENTORY_ID,
                        "_goose/unstable/providers/list",
                        json!({"providerIds": []}),
                    )));
                }
                GooseSelection::Provider { provider, model } => {
                    self.goose = GooseSelection::Model { model };
                    if let Some(setting) = self.strict_config(
                        GOOSE_PROVIDER_ID,
                        Control::GooseProvider,
                        "provider",
                        &provider,
                        session,
                    )? {
                        return Ok(Some(setting));
                    }
                }
                GooseSelection::Model { model } => {
                    self.goose = GooseSelection::Done;
                    self.index = 1;
                    return self.strict_config(
                        GOOSE_MODEL_ID,
                        Control::Model,
                        "model",
                        &model,
                        session,
                    );
                }
                state @ (GooseSelection::Native | GooseSelection::Done) => {
                    self.goose = state;
                    return Ok(None);
                }
                GooseSelection::Inventory { .. } => {
                    unreachable!("inventory must settle before selection advances")
                }
            }
        }
    }

    fn strict_config(
        &mut self,
        id: u64,
        control: Control,
        config_id: &str,
        value: &str,
        session: &str,
    ) -> Result<Option<Wire>, ProviderError> {
        let option = named_selector(&self.state["configOptions"], config_id)?
            .filter(|option| accepts(option, value))
            .ok_or(ProviderError::Unsupported(control.description()))?;
        self.confirmed.push((config_id.into(), value.into()));
        if option["currentValue"] == value {
            return Ok(None);
        }
        self.pending = Some(Pending {
            id,
            control,
            value: json!(value),
            config_id: Some(config_id.into()),
            strict: true,
        });
        Ok(Some((
            id,
            "session/set_config_option",
            json!({"sessionId":session,"configId":config_id,"value":value}),
        )))
    }

    fn hermes_mode<'a>(&self, requested: &'a str) -> &'a str {
        let offered = |value| {
            legacy(
                &self.state["modes"],
                "availableModes",
                "id",
                "currentModeId",
                value,
            )
            .is_some()
                || selector(&self.state["configOptions"], "mode", value).is_some()
                || named_selector(&self.state["configOptions"], "edit_approval_policy")
                    .is_ok_and(|option| option.is_some_and(|option| accepts(option, value)))
        };
        if offered(requested) {
            return requested;
        }
        let policy = match requested {
            "default" => "ask",
            "accept_edits" => "workspace_session",
            "dont_ask" => "session",
            _ => return requested,
        };
        if offered(policy) { policy } else { requested }
    }

    // Apply explicitly authorized settings in the peer's advertised order,
    // then resolve model/mode/thinking against the refreshed configuration.
    fn next_boolean(
        &mut self,
        request: &LaunchRequest,
        session: &str,
    ) -> Result<Option<(u64, &'static str, Value)>, ProviderError> {
        if self.boolean_done.len() == request.acp_boolean_options.len() {
            return Ok(None);
        }
        let options = &self.state["configOptions"];
        for id in request.acp_boolean_options.keys() {
            boolean_state(options, id)?;
        }
        let options = options.as_array().expect("validated boolean settings");
        for option in options {
            let Some(config_id) = option["id"].as_str() else {
                continue;
            };
            let Some(value) = request.acp_boolean_options.get(config_id) else {
                continue;
            };
            if !self.boolean_done.insert(config_id.to_owned())
                || option["currentValue"].as_bool() == Some(*value)
            {
                continue;
            }
            let id = 9 + self.boolean_done.len() as u64;
            self.pending = Some(Pending {
                id,
                control: Control::Boolean,
                value: json!(value),
                config_id: Some(config_id.into()),
                strict: false,
            });
            return Ok(Some((
                id,
                "session/set_config_option",
                json!({
                    "sessionId":session,"configId":config_id,"type":"boolean","value":value
                }),
            )));
        }
        Ok(None)
    }

    pub(crate) fn expects(&self, id: u64) -> bool {
        id == GOOSE_INVENTORY_ID && matches!(self.goose, GooseSelection::Inventory { .. })
            || self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.id == id)
    }

    pub(crate) fn accept(
        &mut self,
        id: u64,
        response: &Value,
        rejected: bool,
    ) -> Result<(), ProviderError> {
        if id == GOOSE_INVENTORY_ID {
            let GooseSelection::Inventory { provider, model } = std::mem::take(&mut self.goose)
            else {
                unreachable!("expected inventory response");
            };
            self.goose = if !rejected && goose_configured(response, &provider) {
                GooseSelection::Provider { provider, model }
            } else {
                GooseSelection::Native
            };
            return Ok(());
        }
        let pending = self
            .pending
            .take_if(|pending| pending.id == id)
            .expect("expected ACP setup response");
        if rejected {
            if matches!(pending.control, Control::Boolean) {
                return Err(ProviderError::Protocol(
                    "ACP rejected a boolean option".into(),
                ));
            }
            return Err(ProviderError::Protocol(format!(
                "Provider rejected {}",
                pending.control.description()
            )));
        }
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
            if let Some(id) = pending.config_id {
                let applied = if matches!(pending.control, Control::Boolean) {
                    boolean_state(response.get("configOptions").expect("checked"), &id)
                        .is_ok_and(|value| Some(value) == pending.value.as_bool())
                } else if pending.strict {
                    named_selector(&response["configOptions"], &id)?
                        .is_some_and(|option| option["currentValue"] == pending.value)
                } else {
                    options
                        .iter()
                        .any(|opt| opt["id"] == id && opt["currentValue"] == pending.value)
                };
                if !applied {
                    return Err(ProviderError::Protocol(format!(
                        "Provider did not apply {}",
                        pending.control.description()
                    )));
                }
            }
            self.state["configOptions"] = Value::Array(options.clone());
        } else if pending.config_id.is_some() {
            return Err(ProviderError::Protocol(format!(
                "Provider did not confirm {}",
                pending.control.description()
            )));
        }
        Ok(())
    }
}

pub(crate) fn validate_boolean_options(request: &LaunchRequest) -> Result<(), ProviderError> {
    if request.acp_boolean_options.is_empty() {
        return Ok(());
    }
    if request.provider != Provider::Acp {
        return Err(ProviderError::Unsupported("ACP boolean options"));
    }
    if request.acp_boolean_options.len() > 16
        || !request
            .acp_boolean_options
            .keys()
            .all(|id| valid(id) && id.trim() == id)
    {
        return Err(ProviderError::Protocol(
            "Invalid ACP boolean options".into(),
        ));
    }
    Ok(())
}

fn boolean_state(options: &Value, id: &str) -> Result<bool, ProviderError> {
    let mut matching = options
        .as_array()
        .into_iter()
        .flatten()
        .filter(|option| option["id"] == id);
    let option = matching
        .next()
        .ok_or(ProviderError::Unsupported("ACP boolean option"))?;
    if matching.next().is_some() || option["type"] != "boolean" {
        return Err(ProviderError::Protocol(
            "ACP option is not an unambiguous boolean".into(),
        ));
    }
    option["currentValue"]
        .as_bool()
        .ok_or_else(|| ProviderError::Protocol("ACP returned an invalid boolean option".into()))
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

fn named_selector<'a>(options: &'a Value, id: &str) -> Result<Option<&'a Value>, ProviderError> {
    let Some(options) = options.as_array() else {
        return Ok(None);
    };
    let mut matches = options.iter().filter(|option| option["id"] == id);
    let first = matches.next();
    if options.len() > 256
        || matches.next().is_some()
        || first.is_some_and(|option| option["type"] != "select")
    {
        return Err(ProviderError::Protocol(
            "Invalid ACP configuration selector".into(),
        ));
    }
    Ok(first)
}

fn goose_configured(response: &Value, provider: &str) -> bool {
    let Some(entries) = response["entries"]
        .as_array()
        .filter(|entries| entries.len() <= 256)
    else {
        return false;
    };
    let mut matching = entries
        .iter()
        .filter(|entry| entry["providerId"] == provider);
    let configured = matching
        .next()
        .is_some_and(|entry| entry["configured"] == true);
    configured && matching.next().is_none()
}

#[cfg(test)]
#[path = "acp_selection_tests.rs"]
mod tests;
