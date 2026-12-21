use super::*;

const MAX_PROMPT_TERMS: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct StepPrompt(Vec<Part>);

#[derive(Clone, Debug, Deserialize, Serialize)]
enum Part {
    Literal(String),
    Output { step: String, path: Vec<String> },
    Named(String),
    Expression(String),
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

    pub(crate) fn has_expressions(&self) -> bool {
        self.0
            .iter()
            .any(|part| matches!(part, Part::Expression(_)))
    }

    fn expression_sources(&self) -> Result<Vec<String>, String> {
        let mut sources = Vec::new();
        for part in &self.0 {
            let source = match part {
                Part::Named(name) => format!("values.{name}"),
                Part::Expression(source) => source.clone(),
                _ => continue,
            };
            if sources.len() >= MAX_PROMPT_TERMS {
                return Err("too many inline prompt expressions".into());
            }
            sources.push(source);
        }
        Ok(sources)
    }

    pub(crate) fn render_with_context(
        &self,
        inputs: &BTreeMap<&str, Value>,
        event: &Event,
        outputs: &BTreeMap<String, Value>,
        definitions: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        if !self.has_expressions() {
            let named = condition::project(self.names(), inputs, event, outputs, definitions)?;
            return self.render_with_values(outputs, &named);
        }
        let sources = self.expression_sources()?;
        let remaining = MAX_PROMPT_BYTES
            .checked_sub(self.static_bytes())
            .ok_or("rendered prompt exceeds 64 KiB")?;
        let mut rendered = condition::render_prompt_expressions(
            &sources,
            inputs,
            event,
            &event_prompt(event)?,
            outputs,
            definitions,
            remaining,
        )?
        .into_iter();
        self.render_parts(outputs, |_| rendered.next().map(std::borrow::Cow::Owned))
    }

    pub(crate) fn render_with_values(
        &self,
        outputs: &BTreeMap<String, Value>,
        named: &BTreeMap<String, Value>,
    ) -> Result<String, String> {
        self.render_parts(outputs, |part| match part {
            Part::Named(name) => named.get(name).map(part_value),
            _ => None,
        })
    }

    fn render_parts<'a>(
        &'a self,
        outputs: &'a BTreeMap<String, Value>,
        mut expression: impl FnMut(&Part) -> Option<std::borrow::Cow<'a, str>>,
    ) -> Result<String, String> {
        let mut prompt = String::new();
        for part in &self.0 {
            let text = match part {
                Part::Literal(text) => std::borrow::Cow::Borrowed(text.as_str()),
                Part::Named(_) | Part::Expression(_) => {
                    expression(part).ok_or("workflow prompt expression is unavailable")?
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
                    part_value(value)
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
                Part::Output { .. } | Part::Named(_) | Part::Expression(_) => 0,
            })
            .sum()
    }

    pub(crate) fn deferred(&self) -> bool {
        self.0.iter().any(|part| !matches!(part, Part::Literal(_)))
    }
}

fn part_value(value: &Value) -> std::borrow::Cow<'_, str> {
    match value.as_str() {
        Some(text) => std::borrow::Cow::Borrowed(text),
        None => std::borrow::Cow::Owned(value.to_string()),
    }
}

fn ordinary_expression(expression: &str) -> bool {
    matches!(
        expression,
        "paseo.prompt" | "pilsner.prompt" | "paseo.context" | "pilsner.context"
    ) || expression
        .strip_prefix("paseo.inputs.")
        .or_else(|| expression.strip_prefix("pilsner.inputs."))
        .is_some_and(valid_slug)
}

fn deferred_part(
    expression: &str,
    schemas: Option<&BTreeMap<String, Value>>,
) -> Result<Part, String> {
    if let Some(path) = expression.strip_prefix("steps.")
        && output(path, None).is_ok()
    {
        return output(path, schemas);
    }
    if let Some(name) = expression
        .strip_prefix("values.")
        .filter(|name| valid_slug(name))
    {
        return Ok(Part::Named(name.into()));
    }
    Ok(Part::Expression(expression.into()))
}

pub(crate) fn requires_sequence(mut template: &str) -> bool {
    while let Some((_, rest)) = template.split_once("${{") {
        let Some((expression, after)) = rest.split_once("}}") else {
            return false;
        };
        let expression = expression.trim();
        if !ordinary_expression(expression)
            && matches!(deferred_part(expression, None), Ok(Part::Expression(_)))
        {
            return true;
        }
        template = after;
    }
    false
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
    if prepared.has_expressions() {
        condition::validate_prompt_expressions(
            &prepared.expression_sources()?,
            inputs,
            schemas,
            definitions,
        )?;
    } else {
        for name in prepared.names() {
            condition::validate_with_values(
                &format!("values.{name}"),
                inputs,
                schemas,
                definitions,
            )?;
        }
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
        if !ordinary_expression(expression) {
            if !literal.is_empty() {
                static_bytes += literal.len();
                parts.push(Part::Literal(std::mem::take(&mut literal)));
            }
            parts.push(deferred_part(expression, schemas)?);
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
            "${{ steps.classify.outputs.repo.unknown ?? paseo.inputs.name }}",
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
    #[test]
    fn inline_expressions_are_lazy_but_validate_every_branch() {
        let template = "selected=${{ (paseo.inputs.name ?? steps.classify.outputs.text) }} data=${{ values.pick || 'fallback' }}";
        let authored = trigger(template);
        let schemas = BTreeMap::from([(
            "classify".into(),
            json!({"type":"object","properties":{"text":{"type":"string"}}}),
        )]);
        let definitions = BTreeMap::from([("pick".into(), "false".into())]);
        assert!(requires_sequence(template));
        assert!(!requires_sequence(
            "legacy ${{ values.pick }} ${{ paseo.inputs.name }}"
        ));
        assert!(!requires_sequence(
            "legacy ${{ steps.classify.outputs.text }}"
        ));
        validate_step_prompt(&authored.inputs, template, &schemas, &definitions).unwrap();

        let body = "fixture";
        let event = Event::manual(None, body.into(), BTreeMap::new());
        let untrusted = "${{ steps.unknown.outputs.secret }}";
        let inputs = BTreeMap::from([("name", json!(untrusted))]);
        let prepared = authored.prepare_step_prompt(&event, &inputs).unwrap();
        assert!(prepared.has_expressions());
        let stored = serde_json::to_value(&prepared).unwrap();
        let prepared: StepPrompt = serde_json::from_value(stored).unwrap();
        assert_eq!(
            prepared
                .render_with_context(&inputs, &event, &BTreeMap::new(), &definitions)
                .unwrap(),
            format!("selected={untrusted} data=fallback")
        );
        assert!(prepared.render(&BTreeMap::new()).is_err());
        let outputs = BTreeMap::from([("classify".into(), json!({"text":"chosen"}))]);
        assert_eq!(
            prepared
                .render_with_context(&BTreeMap::new(), &event, &outputs, &definitions)
                .unwrap(),
            "selected=chosen data=fallback"
        );
        for invalid in [
            "${{ 'safe' ?? paseo.inputs.unknown }}",
            "${{ 'safe' ?? steps.classify.outputs.unknown }}",
            "${{ 'safe' ?? steps.future.outputs.text }}",
            "${{ 'safe' ?? values.unknown }}",
        ] {
            assert!(
                validate_step_prompt(&authored.inputs, invalid, &schemas, &definitions).is_err()
            );
        }
    }

    #[test]
    fn inline_expressions_bound_total_rendered_and_parser_work() {
        let event = Event::manual(None, "body".into(), BTreeMap::new());
        let inputs = BTreeMap::from([("name", json!("a".repeat(MAX_PROMPT_BYTES / 2)))]);
        let prompt = trigger("prefix=${{ paseo.inputs.name ?? '' }}${{ paseo.inputs.name ?? '' }}");
        let prepared = prompt.prepare_step_prompt(&event, &inputs).unwrap();
        assert!(
            prepared
                .render_with_context(&inputs, &event, &BTreeMap::new(), &BTreeMap::new())
                .is_err()
        );

        // Every root and referenced value shares one budget for one interpolation pass.
        let broad = "${{ true && true }}".repeat(MAX_PROMPT_TERMS + 1);
        assert!(
            validate_step_prompt(&prompt.inputs, &broad, &BTreeMap::new(), &BTreeMap::new())
                .is_err()
        );
        let json_prompt =
            trigger("${{ paseo.context ?? false }} ${{ paseo.inputs.name == null }} ${{ (null) }}");
        let mut event = event;
        event.context = Some(json!({"array":[1,2]}));
        let prepared = json_prompt
            .prepare_step_prompt(&event, &BTreeMap::new())
            .unwrap();
        assert_eq!(
            prepared
                .render_with_context(&BTreeMap::new(), &event, &BTreeMap::new(), &BTreeMap::new())
                .unwrap(),
            r#"{"array":[1,2]} true null"#
        );
    }
}
