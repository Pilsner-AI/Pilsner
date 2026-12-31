use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    yaml: String,
    selection: Option<crate::model::Agent>,
}

pub(super) async fn edit(
    State(s): State<AppState>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Json(draft): Json<Draft>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&headers)?, "configure")?;
        let original = Trigger::parse_document(&draft.yaml, None).map_err(Fault::Invalid)?;
        if original.run.fixed_schedule() {
            return Err(Fault::Invalid("Fixed schedule triggers do not run an agent.".into()));
        }
        let authored = original.run.agent.static_agent().ok_or_else(|| {
            Fault::Invalid("Edit named agent choices in YAML.".into())
        })?;
        if let Some(mut selection) = draft.selection {
            selection.options = authored.options.clone();
            let updated = patch_agent(&draft.yaml, &selection)?;
            let changed = Trigger::parse_document(&updated, None).map_err(Fault::Invalid)?;
            if let Some(issue) = s.store.trigger_launch_validation(&org, &changed)? {
                return Err(Fault::Invalid(format!("run.{}: {}", issue.path(), issue.message)));
            }
            Ok(Json(json!({"yaml":updated})))
        } else {
            let (workspace, choices) = s.store.trigger_draft_choices(&org, &original.run.target)?;
            let agent = authored;
            Ok(Json(json!({"workspace":workspace,"choices":choices,"agent":{
                "provider":agent.provider,"model":agent.model,"mode":agent.mode,"thinkingOptionId":agent.thinking_option_id,
            }})))
        }
    }).await
}

fn patch_agent(yaml: &str, selection: &crate::model::Agent) -> Result<String, Fault> {
    let invalid = || {
        Fault::Invalid("Edit the agent block in YAML to preserve this draft's formatting.".into())
    };
    let mut parsed: serde_yaml::Value = serde_yaml::from_str(yaml).map_err(|_| invalid())?;
    let mut agent = serde_yaml::to_value(selection).map_err(|_| invalid())?;
    agent
        .as_mapping_mut()
        .ok_or_else(invalid)?
        .retain(|_, value| {
            !value.is_null() && !value.as_mapping().is_some_and(|map| map.is_empty())
        });
    let agent_yaml = serde_yaml::to_string(&agent).map_err(|_| invalid())?;
    let mut in_run = false;
    let mut at = 0;
    let mut first = None;
    let mut end = None;
    for line in yaml.split_inclusive('\n') {
        let count = line.len() - line.trim_start_matches(' ').len();
        let trimmed = line.trim();
        if first.is_some() && count <= 2 && !trimmed.is_empty() {
            end = Some(at);
            break;
        }
        if count == 0 && !trimmed.is_empty() && !trimmed.starts_with('#') {
            in_run = trimmed
                .split_once('#')
                .map_or(trimmed, |(value, _)| value.trim_end())
                == "run:";
        }
        if in_run && count == 2 && trimmed.starts_with("agent:") {
            first = Some(at);
        }
        at += line.len();
    }
    let start = first.ok_or_else(invalid)?;
    let end = end.unwrap_or(yaml.len());
    let existing = &yaml[start..end];
    // Comments and anchored/nonstandard layouts stay editable in the raw YAML.
    if existing.contains('#') {
        return Err(invalid());
    }
    let mut updated = format!("{}  agent:\n", &yaml[..start]);
    for line in agent_yaml.lines() {
        updated.push_str("    ");
        updated.push_str(line);
        updated.push('\n');
    }
    updated.push_str(&yaml[end..]);
    parsed["run"]["agent"] = agent;
    let reparsed: serde_yaml::Value = serde_yaml::from_str(&updated).map_err(|_| invalid())?;
    if parsed != reparsed {
        return Err(invalid());
    }
    Ok(updated)
}
