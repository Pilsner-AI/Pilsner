use super::*;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct StepPrompt(Vec<Part>);

#[derive(Clone, Debug, Deserialize, Serialize)]
enum Part {
    Literal(String),
    Output { step: String, path: Vec<String> },
    Named(String),
}

impl StepPrompt {
    pub(crate) fn render(&self, outputs: &BTreeMap<String, Value>) -> Result<String, String> {
        self.render_with_values(outputs, &BTreeMap::new())
    }

    pub(crate) fn names(&self) -> std::collections::BTreeSet<&str> {
        self.0
            .iter()
            .filter_map(|part| match part {
                Part::Named(name) => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn render_with_values(
        &self,
        outputs: &BTreeMap<String, Value>,
        named: &BTreeMap<String, Value>,
    ) -> Result<String, String> {
        let mut prompt = String::new();
        for part in &self.0 {
            let text = match part {
                Part::Literal(text) => std::borrow::Cow::Borrowed(text.as_str()),
                Part::Named(name) => {
                    let value = named.get(name).ok_or("workflow value is unavailable")?;
                    match value.as_str() {
                        Some(text) => std::borrow::Cow::Borrowed(text),
                        None => std::borrow::Cow::Owned(value.to_string()),
                    }
                }
                Part::Output { step, path } => {
                    let mut value = outputs
                        .get(step)
                        .ok_or("prior step output is unavailable")?;
                    for key in path {
                        value = value
                            .as_object()
                            .and_then(|object| object.get(key))
                            .ok_or("declared step output property is missing")?;
                    }
                    match value.as_str() {
                        Some(text) => std::borrow::Cow::Borrowed(text),
                        None => std::borrow::Cow::Owned(value.to_string()),
                    }
                }
            };
            if text.len() > MAX_PROMPT_BYTES - prompt.len() {
                return Err("rendered prompt exceeds 64 KiB".into());
            }
            prompt.push_str(&text);
        }
        Ok(prompt)
    }

    pub(crate) fn static_bytes(&self) -> usize {
        self.0
            .iter()
            .map(|part| match part {
                Part::Literal(text) => text.len(),
                Part::Output { .. } | Part::Named(_) => 0,
            })
            .sum()
    }

    pub(crate) fn deferred(&self) -> bool {
        self.0.iter().any(|part| !matches!(part, Part::Literal(_)))
    }
}

pub(crate) fn validate_step_prompt(
    inputs: &BTreeMap<String, InputRule>,
    template: &str,
    schemas: &BTreeMap<String, Value>,
    definitions: &BTreeMap<String, String>,
) -> Result<(), String> {
    validate_inputs(inputs, true)?;
    let defaults = inputs
        .iter()
        .filter_map(|(name, rule)| Some((name.as_str(), prompt_value(rule.default.as_ref()?))))
        .collect();
    let prepared = compile(
        inputs,
        template,
        &defaults,
        "",
        "null",
        false,
        Some(schemas),
    )?;
    for name in prepared.names() {
        condition::validate_with_values(&format!("values.{name}"), inputs, schemas, definitions)?;
    }
    Ok(())
}

pub(super) fn prepare(
    inputs: &BTreeMap<String, InputRule>,
    template: &str,
    event: &Event,
    values: &BTreeMap<&str, Value>,
) -> Result<StepPrompt, String> {
    let values = values
        .iter()
        .map(|(&name, value)| (name, prompt_value(value)))
        .collect();
    let context = event
        .context
        .as_ref()
        .map(Value::to_string)
        .unwrap_or_else(|| "null".into());
    compile(
        inputs,
        template,
        &values,
        &event_prompt(event)?,
        &context,
        event.source == "webhook.received",
        None,
    )
}

fn property(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn output(expr: &str, schemas: Option<&BTreeMap<String, Value>>) -> Result<Part, String> {
    let mut pieces = expr.split('.');
    let step = pieces
        .next()
        .filter(|step| valid_slug(step))
        .ok_or("invalid step output reference")?;
    if pieces.next() != Some("outputs") {
        return Err("invalid step output reference".into());
    }
    let path: Vec<_> = pieces.map(str::to_owned).collect();
    if path.is_empty() || !path.iter().all(|key| property(key)) {
        return Err("invalid step output reference".into());
    }
    if let Some(schemas) = schemas {
        let mut schema = schemas
            .get(step)
            .ok_or("referenced step must precede this step and declare outputs")?;
        for key in &path {
            schema = schema
                .get("properties")
                .and_then(Value::as_object)
                .and_then(|properties| properties.get(key))
                .ok_or("referenced output property must be declared")?;
        }
    }
    Ok(Part::Output {
        step: step.into(),
        path,
    })
}

fn compile(
    inputs: &BTreeMap<String, InputRule>,
    template: &str,
    values: &BTreeMap<&str, String>,
    event_prompt: &str,
    context: &str,
    append_webhook: bool,
    schemas: Option<&BTreeMap<String, Value>>,
) -> Result<StepPrompt, String> {
    if template.is_empty() || template.len() > MAX_PROMPT_BYTES {
        return Err("run.prompt is required and limited to 64 KiB".into());
    }
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut static_bytes = 0;
    let mut emitted_prompt = false;
    let mut rest = template;
    loop {
        let Some((before, expression)) = rest.split_once("${{") else {
            literal.push_str(rest);
            break;
        };
        literal.push_str(before);
        let (expression, after) = expression
            .split_once("}}")
            .ok_or("unterminated prompt expression")?;
        let expression = expression.trim();
        if expression.starts_with("steps.") || expression.starts_with("values.") {
            if !literal.is_empty() {
                static_bytes += literal.len();
                parts.push(Part::Literal(std::mem::take(&mut literal)));
            }
            if let Some(path) = expression.strip_prefix("steps.") {
                parts.push(output(path, schemas)?);
            } else {
                let name = expression
                    .strip_prefix("values.")
                    .filter(|name| valid_slug(name))
                    .ok_or("invalid workflow value reference")?;
                parts.push(Part::Named(name.to_owned()));
            }
        } else {
            emitted_prompt |= matches!(expression, "paseo.prompt" | "pilsner.prompt");
            // Ordinary expressions have the same names and rules as single prompts.
            literal.push_str(prompt_expression(
                inputs,
                expression,
                values,
                event_prompt,
                context,
            )?);
        }
        if static_bytes + literal.len() > MAX_PROMPT_BYTES {
            return Err("rendered prompt exceeds 64 KiB".into());
        }
        rest = after;
    }
    if append_webhook && !emitted_prompt {
        literal.push_str("\n\n");
        literal.push_str(event_prompt);
    }
    if static_bytes + literal.len() > MAX_PROMPT_BYTES {
        return Err("rendered prompt exceeds 64 KiB".into());
    }
    if !literal.is_empty() {
        parts.push(Part::Literal(literal));
    }
    Ok(StepPrompt(parts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn trigger(prompt: &str) -> Trigger {
        serde_json::from_value(json!({
            "name":"fixture","on":{"manual.run":{}},
            "inputs":{"name":{"type":"string","required":true}},
            "run":{"target":{"workspace":"fixture"},"agent":{"provider":"codex"},"prompt":prompt}
        }))
        .unwrap()
    }

    #[test]
    fn stages_only_declared_references_and_never_expands_inserted_data() {
        let template = "input=${{ paseo.inputs.name }} nested=${{ steps.classify.outputs.repo.name }} number=${{ steps.classify.outputs.code }}";
        let trigger = trigger(template);
        let schemas = BTreeMap::from([(
            "classify".into(),
            json!({"type":"object","properties":{
                "repo":{"type":"object","properties":{"name":{"type":"string"}}},
                "code":{"type":"integer"}
            }}),
        )]);
        let synthetic = "${{ steps.other.outputs.secret }}";
        let values = BTreeMap::from([("name", json!(synthetic))]);
        let event = Event::manual(None, String::new(), BTreeMap::new());
        assert!(trigger.render_with_inputs(&event, &values).is_err());
        assert!(validate_workflow_prompt(&trigger.inputs, template).is_err());
        validate_step_prompt(&trigger.inputs, template, &schemas, &BTreeMap::new()).unwrap();
        let prepared = trigger.prepare_step_prompt(&event, &values).unwrap();
        assert!(prepared.deferred());
        assert_eq!(
            prepared.static_bytes(),
            format!("input={synthetic} nested= number=").len()
        );
        let prepared: StepPrompt =
            serde_json::from_str(&serde_json::to_string(&prepared).unwrap()).unwrap();
        for invalid in [
            "${{ steps.later.outputs.repo }}",
            "${{ steps.classify.outputs.repo.unknown }}",
            "${{ steps.classify.outputs }}",
            "${{ steps.classify.outputs.repo[0] }}",
            "${{ steps.classify.outputs.repo.name ?? paseo.inputs.name }}",
        ] {
            assert!(
                validate_step_prompt(&trigger.inputs, invalid, &schemas, &BTreeMap::new()).is_err(),
                "{invalid}"
            );
        }
        assert!(prepared.render(&BTreeMap::new()).is_err());
        let missing = BTreeMap::from([("classify".into(), json!({"repo":{"name":"example"}}))]);
        assert!(prepared.render(&missing).is_err());
        let outputs = BTreeMap::from([(
            "classify".into(),
            json!({"repo":{"name":synthetic},"code":42}),
        )]);
        assert_eq!(
            prepared.render(&outputs).unwrap(),
            format!("input={synthetic} nested={synthetic} number=42")
        );
    }

    #[test]
    fn the_final_expansion_has_a_byte_limit_and_ordinary_prompts_stay_compatible() {
        let event = Event::manual(None, "body".into(), BTreeMap::new());
        let values = BTreeMap::from([("name", json!("test"))]);
        let ordinary =
            trigger("${{ pilsner.prompt }} ${{ paseo.inputs.name }} ${{ paseo.context }}");
        let prepared = ordinary.prepare_step_prompt(&event, &values).unwrap();
        assert!(!prepared.deferred());
        assert_eq!(
            prepared.render(&BTreeMap::new()),
            ordinary.render_with_inputs(&event, &values)
        );
        let dynamic = trigger("x${{ steps.first.outputs.text }}");
        let prepared = dynamic.prepare_step_prompt(&event, &values).unwrap();
        for (len, ok) in [(MAX_PROMPT_BYTES - 1, true), (MAX_PROMPT_BYTES, false)] {
            let outputs = BTreeMap::from([("first".into(), json!({"text":"x".repeat(len)}))]);
            assert_eq!(prepared.render(&outputs).is_ok(), ok);
        }
    }
}
