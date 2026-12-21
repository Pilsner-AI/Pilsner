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
    Output { step: String, path: Vec<String> },
    Concatenated(Vec<Part>),
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) enum Part {
    Literal(String),
    Input(String),
    Output { step: String, path: Vec<String> },
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Reference<'a> {
    Input(&'a str),
    Output { step: &'a str, path: &'a [String] },
}

impl Part {
    fn reference(&self) -> Option<Reference<'_>> {
        match self {
            Self::Literal(_) => None,
            Self::Input(name) => Some(Reference::Input(name)),
            Self::Output { step, path } => Some(Reference::Output { step, path }),
        }
    }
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
            references += 1;
            if references > MAX_REFERENCES {
                return None;
            }
            parts.push(parse_reference(expression.trim())?);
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
        match parts.as_slice() {
            [Part::Input(name)] => Some(Self::Input(name.clone())),
            [Part::Output { step, path }] => Some(Self::Output {
                step: step.clone(),
                path: path.clone(),
            }),
            _ => Some(Self::Concatenated(parts)),
        }
    }

    pub(crate) fn dynamic(&self) -> bool {
        !matches!(self, Self::Literal(_))
    }

    pub(crate) fn composed(&self) -> bool {
        matches!(self, Self::Concatenated(_))
    }

    pub(crate) fn depends_on_outputs(&self) -> bool {
        self.references()
            .any(|reference| matches!(reference, Reference::Output { .. }))
    }

    fn references(&self) -> impl Iterator<Item = Reference<'_>> {
        let (single, parts) = match self {
            Self::Literal(_) => (None, &[][..]),
            Self::Input(name) => (Some(Reference::Input(name)), &[][..]),
            Self::Output { step, path } => (Some(Reference::Output { step, path }), &[][..]),
            Self::Concatenated(parts) => (None, parts.as_slice()),
        };
        single
            .into_iter()
            .chain(parts.iter().filter_map(Part::reference))
    }

    fn render<'a>(
        &'a self,
        value: impl Fn(Reference<'a>) -> Option<&'a str>,
    ) -> Option<Cow<'a, str>> {
        match self {
            Self::Literal(name) => Some(Cow::Borrowed(name)),
            Self::Input(name) => Some(Cow::Borrowed(value(Reference::Input(name))?)),
            Self::Output { step, path } => {
                Some(Cow::Borrowed(value(Reference::Output { step, path })?))
            }
            Self::Concatenated(parts) => {
                let mut output = String::new();
                for part in parts {
                    output.push_str(match part {
                        Part::Literal(text) => text,
                        part => value(part.reference()?)?,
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

fn parse_reference(expression: &str) -> Option<Part> {
    if let Some(name) = expression
        .strip_prefix("paseo.inputs.")
        .or_else(|| expression.strip_prefix("pilsner.inputs."))
    {
        return valid_slug(name).then(|| Part::Input(name.into()));
    }
    let mut segments = expression.strip_prefix("steps.")?.split('.');
    let step = segments.next().filter(|step| valid_slug(step))?;
    if segments.next() != Some("outputs") {
        return None;
    }
    let path = segments
        .map(|name| {
            let mut bytes = name.bytes();
            (bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
            .then(|| name.to_owned())
        })
        .collect::<Option<Vec<_>>>()?;
    (!path.is_empty()).then(|| Part::Output {
        step: step.into(),
        path,
    })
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
    compile_pairs_with_outputs(environment, agent, inputs, &BTreeMap::new())
}

/// `prior_schemas` contains only the validated schemas of earlier steps in this workflow.
pub(crate) fn compile_pairs_with_outputs(
    environment: &Selector,
    agent: &Selector,
    inputs: &BTreeMap<String, InputRule>,
    prior_schemas: &BTreeMap<String, Value>,
) -> Result<Pairs, &'static str> {
    const LIMIT: &str = "Routing exceeds its finite combination limit.";
    let references: BTreeSet<_> = environment.references().chain(agent.references()).collect();
    let mut assignments = vec![BTreeMap::new()];
    for reference in references {
        let choices = match reference {
            Reference::Input(name) => input_choices(inputs.get(name))?,
            Reference::Output { step, path } => output_choices(prior_schemas.get(step), path)?,
        };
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
                    assignment.insert(reference, *choice);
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
                    .render(|reference| assignment.get(&reference).copied())
                    .filter(|value| valid_slug(value))
                    .map(Cow::into_owned)
                    .ok_or("A routing selector expands to an invalid name.")
            };
            Ok((render(environment)?, render(agent)?))
        })
        .collect()
}

fn input_choices(rule: Option<&InputRule>) -> Result<BTreeSet<&str>, &'static str> {
    const RULE: &str =
        "Routing inputs must be required or defaulted strings with finite named choices.";
    let rule = rule.ok_or(RULE)?;
    if !matches!(rule.kind, InputKind::String) || (!rule.required && rule.default.is_none()) {
        return Err(RULE);
    }
    rule.choices
        .as_ref()
        .ok_or(RULE)?
        .iter()
        .map(|value| value.as_str().filter(|value| fragment(value)).ok_or(RULE))
        .collect()
}

fn output_choices<'a>(
    schema: Option<&'a Value>,
    path: &[String],
) -> Result<BTreeSet<&'a str>, &'static str> {
    const PATH: &str = "Routing must reference a required output property of an earlier step.";
    const RULE: &str = "Routing outputs must be booleans or strings with finite named choices.";
    if path.is_empty() {
        return Err(PATH);
    }
    let mut schema = schema.ok_or(PATH)?;
    for key in path {
        if schema.get("type").and_then(Value::as_str) != Some("object")
            || !schema
                .get("required")
                .and_then(Value::as_array)
                .is_some_and(|required| required.iter().any(|item| item.as_str() == Some(key)))
        {
            return Err(PATH);
        }
        schema = schema
            .get("properties")
            .and_then(Value::as_object)
            .and_then(|properties| properties.get(key))
            .ok_or(PATH)?;
    }
    let kind = schema.get("type").and_then(Value::as_str).ok_or(RULE)?;
    if !matches!(kind, "string" | "boolean") {
        return Err(RULE);
    }
    let constant = schema.get("const");
    let mut choices = BTreeSet::new();
    if let Some(variants) = schema.get("enum") {
        for value in variants.as_array().ok_or(RULE)? {
            if constant.is_none_or(|constant| constant == value) {
                choices.insert(output_text(value).ok_or(RULE)?);
            }
        }
    } else if let Some(value) = constant {
        choices.insert(output_text(value).ok_or(RULE)?);
    } else if kind == "boolean" {
        choices.extend(["false", "true"]);
    } else {
        return Err(RULE);
    }
    if kind == "string" {
        let min = schema.get("minLength").and_then(Value::as_u64).unwrap_or(0);
        let max = schema
            .get("maxLength")
            .and_then(Value::as_u64)
            .unwrap_or(u64::MAX);
        choices.retain(|value| (min..=max).contains(&(value.chars().count() as u64)));
    }
    if choices.is_empty() || choices.iter().any(|value| !fragment(value)) {
        return Err(RULE);
    }
    Ok(choices)
}

fn output_text(value: &Value) -> Option<&str> {
    match value {
        Value::String(value) => Some(value),
        Value::Bool(true) => Some("true"),
        Value::Bool(false) => Some("false"),
        _ => None,
    }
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
        self.resolve_with_outputs(inputs, &BTreeMap::new())
    }

    /// Resolve using declared, validated results from successful preceding steps.
    pub(crate) fn resolve_with_outputs(
        &self,
        inputs: &BTreeMap<&str, Value>,
        outputs: &BTreeMap<String, Value>,
    ) -> Option<(&str, &str)> {
        let value = |reference| match reference {
            Reference::Input(name) => inputs.get(name)?.as_str(),
            Reference::Output { step, path } => {
                let mut value = outputs.get(step)?;
                for key in path {
                    value = value.as_object()?.get(key)?;
                }
                output_text(value).filter(|text| fragment(text))
            }
        };
        let (environment, _) = self
            .environments
            .get_key_value(self.environment.render(value)?.as_ref())?;
        let (agent, _) = self
            .agents
            .get_key_value(self.agent.render(value)?.as_ref())?;
        self.allows(environment, agent)
            .then_some((environment, agent))
    }

    pub(crate) fn depends_on_outputs(&self) -> bool {
        self.environment.depends_on_outputs() || self.agent.depends_on_outputs()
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
            !self.depends_on_outputs()
                && !self.environment.composed()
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
    fn result_schema(choice: Value) -> BTreeMap<String, Value> {
        let schema = json!({
            "type": "object",
            "properties": {
                "result": {
                    "type": "object",
                    "properties": {"choice": choice},
                    "required": ["choice"]
                }
            },
            "required": ["result"]
        });
        crate::step_output::validate_schema(&schema).unwrap();
        BTreeMap::from([("classify".into(), schema)])
    }

    #[test]
    fn prior_output_and_input_choices_stay_correlated_across_both_selectors() {
        let schemas = result_schema(json!({"type": "string", "enum": ["east", "west"]}));
        let inputs = serde_json::from_value(json!({
            "kind": {"type": "string", "required": true, "choices": ["fast", "safe"]}
        }))
        .unwrap();
        let env = Selector::parse(
            "env-${{ paseo.inputs.kind }}-${{ steps.classify.outputs.result.choice }}",
        )
        .unwrap();
        let agent = Selector::parse(
            "agent-${{ steps.classify.outputs.result.choice }}-${{ pilsner.inputs.kind }}",
        )
        .unwrap();
        assert!(env.depends_on_outputs());
        assert!(agent.depends_on_outputs());
        assert!(compile_pairs(&env, &agent, &inputs).is_err());
        let actual = compile_pairs_with_outputs(&env, &agent, &inputs, &schemas).unwrap();
        assert_eq!(
            actual,
            BTreeSet::from([
                ("env-fast-east".into(), "agent-east-fast".into()),
                ("env-fast-west".into(), "agent-west-fast".into()),
                ("env-safe-east".into(), "agent-east-safe".into()),
                ("env-safe-west".into(), "agent-west-safe".into()),
            ])
        );
    }

    #[test]
    fn boolean_and_const_domains_respect_schema_constraints() {
        let environment = Selector::parse("${{ steps.classify.outputs.result.choice }}").unwrap();
        let agent = Selector::parse("agent").unwrap();
        for (schema, expected) in [
            (json!({"type": "boolean"}), vec!["false", "true"]),
            (json!({"type": "boolean", "enum": [true]}), vec!["true"]),
            (
                json!({"type": "boolean", "enum": [true, false], "const": false}),
                vec!["false"],
            ),
            (json!({"type": "string", "const": "only"}), vec!["only"]),
            (
                json!({"type": "string", "enum": ["short", "r2", "too-long"], "maxLength": 2}),
                vec!["r2"],
            ),
        ] {
            assert_eq!(
                compile_pairs_with_outputs(
                    &environment,
                    &agent,
                    &BTreeMap::new(),
                    &result_schema(schema)
                )
                .unwrap(),
                expected
                    .into_iter()
                    .map(|choice| (choice.into(), "agent".into()))
                    .collect()
            );
        }
    }

    #[test]
    fn only_required_finite_scalar_paths_can_route() {
        let env = Selector::parse("${{ steps.classify.outputs.result.choice }}").unwrap();
        let agent = Selector::parse("agent").unwrap();
        let inputs = BTreeMap::new();
        for property in [
            json!({"type": "string", "maxLength": 4}),
            json!({"type": "string", "enum": ["bad choice", "good"]}),
            json!({"type": "string", "const": "not-in-enum", "enum": ["other"]}),
            json!({"type": "integer", "minimum": 1, "maximum": 2}),
            json!({"type": "object", "properties": {}}),
            json!({"type": "array", "items": {"type": "boolean"}}),
        ] {
            assert!(
                compile_pairs_with_outputs(&env, &agent, &inputs, &result_schema(property))
                    .is_err()
            );
        }
        let schemas = result_schema(json!({"type": "boolean"}));
        let mut optional = schemas.clone();
        optional.get_mut("classify").unwrap()["required"] = json!([]);
        assert!(compile_pairs_with_outputs(&env, &agent, &inputs, &optional).is_err());
        let mut optional = schemas.clone();
        optional.get_mut("classify").unwrap()["properties"]["result"]["required"] = json!([]);
        assert!(compile_pairs_with_outputs(&env, &agent, &inputs, &optional).is_err());
        assert!(compile_pairs_with_outputs(&env, &agent, &inputs, &BTreeMap::new()).is_err());
        for source in [
            "${{ steps.classify.outputs }}",
            "${{ steps.Classify.outputs.choice }}",
            "${{ steps.classify.outputs.result[0] }}",
            "${{ steps.classify.outputs.result..choice }}",
            "${{ steps.classify.outputs.choice ?? paseo.inputs.kind }}",
        ] {
            assert!(Selector::parse(source).is_none(), "{source}");
        }
    }

    #[test]
    fn stored_output_routes_resolve_only_with_results_and_a_proven_pair() {
        let env = Selector::parse("${{ steps.classify.outputs.result.choice }}").unwrap();
        assert!(!env.composed());
        let serialized = json!({"Output": {"step": "classify", "path": ["result", "choice"]}});
        assert_eq!(serde_json::to_value(&env).unwrap(), serialized);
        let destination = Destination {
            daemon: "daemon".into(),
            workspace: "workspace".into(),
            cwd: "/workspace".into(),
        };
        let agent: Agent = serde_json::from_value(json!({"provider": "codex"})).unwrap();
        let mut routing = Routing {
            environment: serde_json::from_value(serialized).unwrap(),
            agent: Selector::parse("agent-${{ steps.classify.outputs.result.choice }}").unwrap(),
            environments: BTreeMap::from([
                ("false".into(), destination.clone()),
                ("true".into(), destination),
            ]),
            agents: BTreeMap::from([
                ("agent-false".into(), agent.clone()),
                ("agent-true".into(), agent),
            ]),
            reachable: Some(BTreeSet::from([("true".into(), "agent-true".into())])),
        };
        let inputs = BTreeMap::new();
        let outputs =
            |choice| BTreeMap::from([("classify".into(), json!({"result": {"choice": choice}}))]);
        assert!(routing.depends_on_outputs());
        assert!(routing.resolve(&inputs).is_none());
        assert_eq!(
            routing.resolve_with_outputs(&inputs, &outputs(json!(true))),
            Some(("true", "agent-true"))
        );
        assert!(
            routing
                .resolve_with_outputs(&inputs, &outputs(json!(false)))
                .is_none()
        );
        assert!(
            routing
                .resolve_with_outputs(&inputs, &outputs(json!({"true": true})))
                .is_none()
        );
        routing.agent = Selector::parse("agent-true").unwrap();
        routing.reachable = None;
        assert!(
            routing
                .resolve_with_outputs(&inputs, &outputs(json!(true)))
                .is_none()
        );
        assert_eq!(routing.pairs().count(), 0);
    }
}
