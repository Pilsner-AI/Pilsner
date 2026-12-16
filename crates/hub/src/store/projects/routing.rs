//! Finite selectors for the daemon environment and complete named agent.
use crate::model::{Agent, InputKind, InputRule, valid_slug};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Deserialize, Serialize)]
pub(crate) enum Selector {
    Literal(String),
    Input(String),
}

impl Selector {
    pub(crate) fn parse(source: &str) -> Option<Self> {
        if valid_slug(source) {
            return Some(Self::Literal(source.to_owned()));
        }
        let expression = source.strip_prefix("${{")?.strip_suffix("}}")?.trim();
        let name = expression
            .strip_prefix("paseo.inputs.")
            .or_else(|| expression.strip_prefix("pilsner.inputs."))?;
        valid_slug(name).then(|| Self::Input(name.to_owned()))
    }

    pub(crate) fn dynamic(&self) -> bool {
        matches!(self, Self::Input(_))
    }

    pub(crate) fn choices<'a>(
        &'a self,
        inputs: &'a BTreeMap<String, InputRule>,
    ) -> Option<BTreeSet<&'a str>> {
        match self {
            Self::Literal(name) => Some(BTreeSet::from([name.as_str()])),
            Self::Input(name) => {
                let rule = inputs.get(name)?;
                if !matches!(rule.kind, InputKind::String)
                    || (!rule.required && rule.default.is_none())
                {
                    return None;
                }
                let choices = rule.choices.as_ref()?;
                choices
                    .iter()
                    .map(|value| value.as_str().filter(|name| valid_slug(name)))
                    .collect()
            }
        }
    }

    fn resolve<'a>(&'a self, inputs: &'a BTreeMap<&str, Value>) -> Option<&'a str> {
        match self {
            Self::Literal(name) => Some(name),
            Self::Input(name) => inputs.get(name.as_str())?.as_str(),
        }
    }

    fn shares_input(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Input(left), Self::Input(right)) if left == right)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Destination {
    pub(crate) daemon: String,
    pub(crate) workspace: String,
    pub(crate) cwd: String,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Routing {
    pub(crate) environment: Selector,
    pub(crate) agent: Selector,
    pub(crate) environments: BTreeMap<String, Destination>,
    pub(crate) agents: BTreeMap<String, Agent>,
}

impl Routing {
    pub(super) fn resolve(&self, inputs: &BTreeMap<&str, Value>) -> Option<(&str, &str)> {
        let (environment, _) = self
            .environments
            .get_key_value(self.environment.resolve(inputs)?)?;
        let (agent, _) = self.agents.get_key_value(self.agent.resolve(inputs)?)?;
        Some((environment, agent))
    }

    pub(crate) fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        let shared_input = self.environment.shares_input(&self.agent);
        self.environments.keys().flat_map(move |env| {
            self.agents
                .keys()
                .filter(move |agent| !shared_input || env == *agent)
                .map(move |agent| (env.as_str(), agent.as_str()))
        })
    }
}
