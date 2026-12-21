//! Finite selectors for the daemon environment and complete named agent.
use crate::model::condition::authority::{Compiled, Dependency};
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
const MAX_EVALUATION_WORK: usize = 32 * 1024;
const LIMIT: &str = "Routing exceeds its finite combination limit.";
const INVALID_NAME: &str = "A routing selector expands to an invalid name.";
pub(crate) type Pairs = BTreeSet<(String, String)>;

#[derive(Clone, Deserialize, Serialize)]
pub(crate) enum Selector {
    Literal(String),
    Input(String),
    Output { step: String, path: Vec<String> },
    Concatenated(Vec<Part>),
    Computed(Vec<Part>),
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) enum Part {
    Literal(String),
    Input(String),
    Output { step: String, path: Vec<String> },
    Expression(String),
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Reference<'a> {
    Input(&'a str),
    Output { step: &'a str, path: &'a [String] },
}

impl Part {
    fn reference(&self) -> Option<Reference<'_>> {
        match self {
            Self::Literal(_) | Self::Expression(_) => None,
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
            let expression = expression.trim();
            if expression.is_empty() {
                return None;
            }
            parts.push(
                parse_reference(expression).unwrap_or_else(|| Part::Expression(expression.into())),
            );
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
        if parts.iter().any(|part| matches!(part, Part::Expression(_))) {
            return Some(Self::Computed(parts));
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

    pub(crate) fn computed(&self) -> bool {
        matches!(self, Self::Computed(_))
    }

    pub(crate) fn depends_on_outputs_with_values(
        &self,
        values: &BTreeMap<String, String>,
    ) -> Result<bool, &'static str> {
        if !self.computed() {
            return Ok(self.depends_on_outputs());
        }
        Ok(Template::new(self, values)?
            .references()
            .any(|dependency| matches!(dependency, Dependency::Output { .. })))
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
            Self::Concatenated(parts) | Self::Computed(parts) => (None, parts.as_slice()),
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
            Self::Computed(_) => None,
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

impl From<Reference<'_>> for Dependency {
    fn from(reference: Reference<'_>) -> Self {
        match reference {
            Reference::Input(name) => Self::Input(name.into()),
            Reference::Output { step, path } => Self::Output {
                step: step.into(),
                path: path.to_vec(),
            },
        }
    }
}

struct Template<'a> {
    selector: &'a Selector,
    expressions: Vec<Compiled<'a>>,
}

impl<'a> Template<'a> {
    fn new(
        selector: &'a Selector,
        values: &'a BTreeMap<String, String>,
    ) -> Result<Self, &'static str> {
        let expressions = match selector {
            Selector::Computed(parts) if parts.len() > 2 * MAX_REFERENCES + 1 => return Err(LIMIT),
            Selector::Computed(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    Part::Expression(source) => Some(Compiled::new(source, values)),
                    _ => None,
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => Vec::new(),
        };
        if expressions.iter().map(Compiled::work).sum::<usize>() > MAX_EVALUATION_WORK {
            return Err(LIMIT);
        }
        Ok(Self {
            selector,
            expressions,
        })
    }

    fn references(&self) -> impl Iterator<Item = Dependency> {
        self.selector.references().map(Dependency::from).chain(
            self.expressions
                .iter()
                .flat_map(|expression| expression.dependencies().iter().cloned()),
        )
    }

    fn render(
        &self,
        inputs: &BTreeMap<&str, Value>,
        outputs: &BTreeMap<String, Value>,
    ) -> Result<String, &'static str> {
        let legacy = |reference| reference_text(reference, inputs, outputs);
        if let Selector::Computed(parts) = self.selector {
            let mut result = String::new();
            let mut expressions = self.expressions.iter();
            for part in parts {
                match part {
                    Part::Literal(text) => result.push_str(text),
                    Part::Expression(_) => result.push_str(
                        &expressions
                            .next()
                            .ok_or(INVALID_NAME)?
                            .render(inputs, outputs)?,
                    ),
                    part => result.push_str(
                        legacy(part.reference().ok_or(INVALID_NAME)?).ok_or(INVALID_NAME)?,
                    ),
                }
                if result.len() > 64 {
                    return Err(INVALID_NAME);
                }
            }
            return valid_slug(&result).then_some(result).ok_or(INVALID_NAME);
        }
        self.selector
            .render(legacy)
            .filter(|name| valid_slug(name))
            .map(Cow::into_owned)
            .ok_or(INVALID_NAME)
    }
}

fn reference_text<'a>(
    reference: Reference<'_>,
    inputs: &'a BTreeMap<&str, Value>,
    outputs: &'a BTreeMap<String, Value>,
) -> Option<&'a str> {
    match reference {
        Reference::Input(name) => inputs.get(name)?.as_str(),
        Reference::Output { step, path } => {
            let mut value = outputs.get(step)?;
            for key in path {
                value = value.as_object()?.get(key)?;
            }
            output_text(value).filter(|text| fragment(text))
        }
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
    compile_pairs_with_values(environment, agent, inputs, prior_schemas, &BTreeMap::new())
}

fn compile_legacy_pairs(
    environment: &Selector,
    agent: &Selector,
    inputs: &BTreeMap<String, InputRule>,
    prior_schemas: &BTreeMap<String, Value>,
) -> Result<Pairs, &'static str> {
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
                    .ok_or(INVALID_NAME)
            };
            Ok((render(environment)?, render(agent)?))
        })
        .collect()
}

/// Prove route pairs using one typed assignment for every shared dependency.
pub(crate) fn compile_pairs_with_values(
    environment: &Selector,
    agent: &Selector,
    inputs: &BTreeMap<String, InputRule>,
    prior_schemas: &BTreeMap<String, Value>,
    values: &BTreeMap<String, String>,
) -> Result<Pairs, &'static str> {
    if !environment.computed() && !agent.computed() {
        return compile_legacy_pairs(environment, agent, inputs, prior_schemas);
    }
    let env = Template::new(environment, values)?;
    let ag = Template::new(agent, values)?;
    let legacy: BTreeSet<_> = environment
        .references()
        .chain(agent.references())
        .map(Dependency::from)
        .collect();
    let dependencies: BTreeSet<_> = env.references().chain(ag.references()).collect();
    if dependencies.len() > 2 * MAX_REFERENCES {
        return Err(LIMIT);
    }
    let mut count = 1;
    let domains = dependencies
        .iter()
        .map(|dependency| {
            let choices = match dependency {
                Dependency::Input(name) if legacy.contains(dependency) => {
                    input_choices(inputs.get(name))?
                        .into_iter()
                        .map(|text| Value::String(text.into()))
                        .collect()
                }
                Dependency::Input(name) => computed_input_choices(inputs.get(name))?,
                Dependency::Output { step, path } => {
                    let leaf = output_leaf(prior_schemas.get(step), path)?;
                    let boolean = leaf["type"] == "boolean";
                    finite_output_choices(leaf)?
                        .into_iter()
                        .map(|text| {
                            if boolean {
                                Value::Bool(text == "true")
                            } else {
                                Value::String(text.into())
                            }
                        })
                        .collect()
                }
            };
            if choices.is_empty() || choices.len() > MAX_ENVIRONMENTS {
                return Err(LIMIT);
            }
            count *= choices.len();
            if count > MAX_COMBINATIONS {
                return Err(LIMIT);
            }
            Ok(choices)
        })
        .collect::<Result<Vec<Vec<Value>>, _>>()?;
    let work = env
        .expressions
        .iter()
        .chain(&ag.expressions)
        .map(Compiled::work)
        .sum::<usize>();
    if count * work.max(1) > MAX_EVALUATION_WORK {
        return Err(LIMIT);
    }
    let mut pairs = BTreeSet::new();
    for assignment in 0..count {
        let mut index = assignment;
        let mut input_values = BTreeMap::new();
        let mut output_values = BTreeMap::new();
        for (dependency, choices) in dependencies.iter().zip(&domains) {
            let value = choices[index % choices.len()].clone();
            index /= choices.len();
            match dependency {
                Dependency::Input(name) => {
                    input_values.insert(name.as_str(), value);
                }
                Dependency::Output { step, path } => {
                    let mut node = output_values
                        .entry(step.clone())
                        .or_insert_with(|| Value::Object(Default::default()));
                    for key in path {
                        node = node
                            .as_object_mut()
                            .ok_or(INVALID_NAME)?
                            .entry(key.clone())
                            .or_insert_with(|| Value::Object(Default::default()));
                    }
                    *node = value;
                }
            }
        }
        pairs.insert((
            env.render(&input_values, &output_values)?,
            ag.render(&input_values, &output_values)?,
        ));
    }
    Ok(pairs)
}

fn computed_input_choices(rule: Option<&InputRule>) -> Result<Vec<Value>, &'static str> {
    const RULE: &str = "Computed routing inputs must have finite string or boolean choices.";
    let rule = rule.ok_or(RULE)?;
    let mut choices = match (&rule.kind, &rule.choices) {
        (InputKind::Boolean, None) => vec![Value::Bool(false), Value::Bool(true)],
        (InputKind::Boolean, Some(choices)) if choices.iter().all(Value::is_boolean) => {
            choices.clone()
        }
        (InputKind::String, Some(choices))
            if choices
                .iter()
                .all(|value| value.as_str().is_some_and(|text| text.len() <= 64)) =>
        {
            choices.clone()
        }
        _ => return Err(RULE),
    };
    if choices.is_empty() || choices.len() > MAX_ENVIRONMENTS {
        return Err(LIMIT);
    }
    if !rule.required && rule.default.is_none() {
        choices.push(Value::Null);
    }
    Ok(choices)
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

fn output_leaf<'a>(schema: Option<&'a Value>, path: &[String]) -> Result<&'a Value, &'static str> {
    const PATH: &str = "Routing must reference a required output property of an earlier step.";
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
    Ok(schema)
}

fn output_choices<'a>(
    schema: Option<&'a Value>,
    path: &[String],
) -> Result<BTreeSet<&'a str>, &'static str> {
    finite_output_choices(output_leaf(schema, path)?)
}

fn finite_output_choices(schema: &Value) -> Result<BTreeSet<&str>, &'static str> {
    const RULE: &str = "Routing outputs must be booleans or strings with finite named choices.";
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
        self.resolve_with_values(inputs, outputs, &BTreeMap::new())
    }

    pub(crate) fn resolve_with_values(
        &self,
        inputs: &BTreeMap<&str, Value>,
        outputs: &BTreeMap<String, Value>,
        values: &BTreeMap<String, String>,
    ) -> Option<(&str, &str)> {
        let environment = Template::new(&self.environment, values)
            .ok()?
            .render(inputs, outputs)
            .ok()?;
        let agent = Template::new(&self.agent, values)
            .ok()?
            .render(inputs, outputs)
            .ok()?;
        let (environment, _) = self.environments.get_key_value(&environment)?;
        let (agent, _) = self.agents.get_key_value(&agent)?;
        self.allows(environment, agent)
            .then_some((environment, agent))
    }

    pub(crate) fn computed(&self) -> bool {
        self.environment.computed() || self.agent.computed()
    }

    pub(crate) fn depends_on_outputs(&self) -> bool {
        self.environment.depends_on_outputs() || self.agent.depends_on_outputs()
    }

    pub(crate) fn depends_on_outputs_with_values(
        &self,
        values: &BTreeMap<String, String>,
    ) -> Result<bool, &'static str> {
        let environment = self.environment.depends_on_outputs_with_values(values)?;
        let agent = self.agent.depends_on_outputs_with_values(values)?;
        Ok(environment || agent)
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
            !self.computed()
                && !self.depends_on_outputs()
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
            if let Some(selector) = Selector::parse(source) {
                assert!(
                    compile_pairs_with_outputs(&selector, &agent, &inputs, &schemas).is_err(),
                    "{source}"
                );
            }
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
    #[test]
    fn computed_routes_correlate_aliases_and_typed_optional_choices() {
        let schemas = result_schema(json!({"type":"string","enum":["east","west"]}));
        let inputs = serde_json::from_value(json!({
            "region": {"type":"string","choices":["west"]}
        }))
        .unwrap();
        let values = BTreeMap::from([
            (
                "base".into(),
                "paseo.inputs.region ?? steps.classify.outputs.result.choice".into(),
            ),
            ("chosen".into(), "values.base".into()),
        ]);
        let env = Selector::parse("env-${{ values.chosen }}").unwrap();
        let agent = Selector::parse("agent-${{ values.base }}").unwrap();
        assert!(env.computed());
        assert!(env.depends_on_outputs_with_values(&values).unwrap());
        assert_eq!(
            compile_pairs_with_values(&env, &agent, &inputs, &schemas, &values).unwrap(),
            BTreeSet::from([
                ("env-east".into(), "agent-east".into()),
                ("env-west".into(), "agent-west".into())
            ])
        );
        let template = Template::new(&env, &values).unwrap();
        assert_eq!(
            template
                .render(
                    &BTreeMap::from([("region", json!("west"))]),
                    &BTreeMap::new()
                )
                .unwrap(),
            "env-west"
        );
        assert!(template.render(&BTreeMap::new(), &BTreeMap::new()).is_err());
    }

    #[test]
    fn computed_routes_reject_forbidden_or_unbounded_dependencies_and_excess_work() {
        let agent = Selector::parse("agent").unwrap();
        let no_inputs = BTreeMap::new();
        let no_values = BTreeMap::new();
        let no_schemas = BTreeMap::new();
        for source in [
            "${{ paseo.prompt || 'env' }}",
            "${{ paseo.context ?? 'env' }}",
            "${{ values.unknown || 'env' }}",
            "${{ true || paseo.inputs.unknown }}",
            "${{ 'invalid name' }}",
        ] {
            let env = Selector::parse(source).unwrap();
            assert!(
                compile_pairs_with_values(&env, &agent, &no_inputs, &no_schemas, &no_values)
                    .is_err(),
                "{source}"
            );
        }
        let inputs = serde_json::from_value(json!({
            "x": {"type":"string","required":true,"choices":(0..16).map(|i|format!("r{i}")).collect::<Vec<_>>()},
            "y": {"type":"string","required":true,"choices":(0..16).map(|i|format!("r{i}")).collect::<Vec<_>>()},
            "unbounded": {"type":"string"}
        })).unwrap();
        let env = Selector::parse("${{ paseo.inputs.unbounded ?? 'env' }}").unwrap();
        assert!(compile_pairs_with_values(&env, &agent, &inputs, &no_schemas, &no_values).is_err());
        let env = Selector::parse("${{ values.route }}").unwrap();
        let values = BTreeMap::from([(
            "route".into(),
            format!(
                "paseo.inputs.x && paseo.inputs.y && {}",
                ["true"; 73]
                    .chunks(10)
                    .map(|chunk| format!("({})", chunk.join(" && ")))
                    .collect::<Vec<_>>()
                    .join(" && ")
            ),
        )]);
        assert_eq!(
            compile_pairs_with_values(&env, &agent, &inputs, &no_schemas, &values).unwrap_err(),
            LIMIT
        );
    }
}
