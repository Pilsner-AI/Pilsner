//! Finite selectors for the daemon environment and complete named agent.
use crate::model::{Agent, InputKind, InputRule, valid_slug};
use crate::project_grants::MAX_ENVIRONMENTS;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

const MAX_REFERENCES: usize = 8;
const MAX_TEMPLATE_BYTES: usize = 1024;
const MAX_COMBINATIONS: usize = MAX_ENVIRONMENTS * MAX_ENVIRONMENTS;
pub(crate) type Pairs = BTreeSet<(String, String)>;

#[derive(Clone, Deserialize, Serialize)]
pub(crate) enum Selector {
    Literal(String),
    Input(String),
    Concatenated(Vec<Part>),
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) enum Part {
    Literal(String),
    Input(String),
}

impl Selector {
    pub(crate) fn parse(source: &str) -> Option<Self> {
        if valid_slug(source) {
            return Some(Self::Literal(source.to_owned()));
        }
        if source.len() > MAX_TEMPLATE_BYTES {
            return None;
        }
        let mut parts = Vec::new();
        let mut remainder = source;
        let mut references = 0;
        while let Some((literal, expression)) = remainder.split_once("${{") {
            if !literal.is_empty() {
                if !fragment(literal) {
                    return None;
                }
                parts.push(Part::Literal(literal.into()));
            }
            let (expression, tail) = expression.split_once("}}")?;
            let expression = expression.trim();
            let name = expression
                .strip_prefix("paseo.inputs.")
                .or_else(|| expression.strip_prefix("pilsner.inputs."))?;
            references += 1;
            if !valid_slug(name) || references > MAX_REFERENCES {
                return None;
            }
            parts.push(Part::Input(name.into()));
            remainder = tail;
        }
        if references == 0 {
            return None;
        }
        if !remainder.is_empty() {
            if !fragment(remainder) {
                return None;
            }
            parts.push(Part::Literal(remainder.into()));
        }
        // Preserve the stored representation and idempotence of existing selectors.
        if let [Part::Input(name)] = parts.as_slice() {
            Some(Self::Input(name.clone()))
        } else {
            Some(Self::Concatenated(parts))
        }
    }

    pub(crate) fn dynamic(&self) -> bool {
        !matches!(self, Self::Literal(_))
    }

    pub(crate) fn composed(&self) -> bool {
        matches!(self, Self::Concatenated(_))
    }

    fn references(&self) -> impl Iterator<Item = &str> {
        let (single, parts) = match self {
            Self::Literal(_) => (None, &[][..]),
            Self::Input(name) => (Some(name.as_str()), &[][..]),
            Self::Concatenated(parts) => (None, parts.as_slice()),
        };
        single
            .into_iter()
            .chain(parts.iter().filter_map(|part| match part {
                Part::Input(name) => Some(name.as_str()),
                Part::Literal(_) => None,
            }))
    }

    fn render<'a>(&'a self, input: impl Fn(&str) -> Option<&'a str>) -> Option<Cow<'a, str>> {
        match self {
            Self::Literal(name) => Some(Cow::Borrowed(name)),
            Self::Input(name) => Some(Cow::Borrowed(input(name)?)),
            Self::Concatenated(parts) => {
                let mut output = String::new();
                for part in parts {
                    output.push_str(match part {
                        Part::Literal(text) => text,
                        Part::Input(name) => input(name)?,
                    });
                    if output.len() > 64 {
                        return None;
                    }
                }
                valid_slug(&output).then_some(Cow::Owned(output))
            }
        }
    }

    fn shares_input(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Input(left), Self::Input(right)) if left == right)
    }
}

fn fragment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
}

pub(crate) fn compile_pairs(
    environment: &Selector,
    agent: &Selector,
    inputs: &BTreeMap<String, InputRule>,
) -> Result<Pairs, &'static str> {
    const RULE: &str =
        "Routing inputs must be required or defaulted strings with finite named choices.";
    const LIMIT: &str = "Routing exceeds its finite combination limit.";
    let names: BTreeSet<_> = environment.references().chain(agent.references()).collect();
    let mut assignments = vec![BTreeMap::new()];
    for name in names {
        let rule = inputs.get(name).ok_or(RULE)?;
        if !matches!(rule.kind, InputKind::String) || (!rule.required && rule.default.is_none()) {
            return Err(RULE);
        }
        let choices: BTreeSet<_> = rule
            .choices
            .as_ref()
            .ok_or(RULE)?
            .iter()
            .map(|value| value.as_str().filter(|value| fragment(value)).ok_or(RULE))
            .collect::<Result<_, _>>()?;
        if choices.is_empty()
            || choices.len() > MAX_ENVIRONMENTS
            || assignments.len() * choices.len() > MAX_COMBINATIONS
        {
            return Err(LIMIT);
        }
        assignments = assignments
            .into_iter()
            .flat_map(|assignment| {
                choices.iter().map(move |choice| {
                    let mut assignment = assignment.clone();
                    assignment.insert(name, *choice);
                    assignment
                })
            })
            .collect();
    }
    assignments
        .iter()
        .map(|assignment| {
            let render = |selector: &Selector| {
                selector
                    .render(|name| assignment.get(name).copied())
                    .filter(|value| valid_slug(value))
                    .map(Cow::into_owned)
                    .ok_or("A routing selector expands to an invalid name.")
            };
            Ok((render(environment)?, render(agent)?))
        })
        .collect()
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Destination {
    pub(crate) daemon: String,
    pub(crate) workspace: String,
    pub(crate) cwd: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Routing {
    pub(crate) environment: Selector,
    pub(crate) agent: Selector,
    pub(crate) environments: BTreeMap<String, Destination>,
    pub(crate) agents: BTreeMap<String, Agent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reachable: Option<Pairs>,
}

impl Routing {
    pub(super) fn resolve(&self, inputs: &BTreeMap<&str, Value>) -> Option<(&str, &str)> {
        let input = |name: &str| inputs.get(name)?.as_str();
        let (environment, _) = self
            .environments
            .get_key_value(self.environment.render(input)?.as_ref())?;
        let (agent, _) = self
            .agents
            .get_key_value(self.agent.render(input)?.as_ref())?;
        self.allows(environment, agent)
            .then_some((environment, agent))
    }

    pub(crate) fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.environments.keys().flat_map(move |env| {
            self.agents
                .keys()
                .filter(move |agent| self.allows(env, agent))
                .map(move |agent| (env.as_str(), agent.as_str()))
        })
    }

    pub(crate) fn allows(&self, environment: &str, agent: &str) -> bool {
        if let Some(reachable) = &self.reachable {
            reachable.contains(&(environment.into(), agent.into()))
        } else {
            // Pre-concatenation rows used either literals or direct references.
            !self.environment.composed()
                && !self.agent.composed()
                && (!self.environment.shares_input(&self.agent) || environment == agent)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_unbounded_expansion_and_keeps_legacy_direct_selectors() {
        let direct = Selector::parse("${{ paseo.inputs.x }}").unwrap();
        assert_eq!(serde_json::to_value(&direct).unwrap(), json!({"Input":"x"}));
        let many = (0..16).map(|i| format!("r{i}")).collect::<Vec<_>>();
        let inputs = serde_json::from_value(json!({
            "x":{"type":"string","required":true,"choices":many},
            "y":{"type":"string","required":true,"choices":many},
            "z":{"type":"string","default":"one","choices":["one","two"]},
        }))
        .unwrap();
        let env = Selector::parse("env-${{ paseo.inputs.x }}-${{ paseo.inputs.y }}").unwrap();
        let agent = Selector::parse("agent-${{ paseo.inputs.z }}").unwrap();
        assert_eq!(compile_pairs(&env, &direct, &inputs).unwrap().len(), 256);
        assert_eq!(
            compile_pairs(&env, &agent, &inputs).unwrap_err(),
            "Routing exceeds its finite combination limit."
        );
        let too_many = "${{ paseo.inputs.x }}".repeat(9);
        assert!(Selector::parse(&too_many).is_none());
        let escaped = r"env-\${{ paseo.inputs.x }}";
        assert!(Selector::parse(escaped).is_none());
    }
}
