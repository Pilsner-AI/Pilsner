use super::*;
use crate::model::{
    Continuation, ContinuationMode, EventRule, LegacyContinuation, Target,
    chat_tools::{Grants, Provider},
    direct_sender, direct_source, valid_slug,
};
use serde::Serialize;
use serde_yaml::Value as Yaml;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    yaml: String,
    fields: Option<Fields>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields {
    #[serde(default)]
    name: Option<String>,
    source: String,
    connection: String,
    audience: String,
    users: Vec<String>,
    resource: String,
    contains: String,
    target_kind: String,
    workspace: String,
    daemon: String,
    cwd: String,
    provider: String,
    model: String,
    mode: String,
    thinking: String,
    continuation: String,
    continuation_key: String,
    prompt: String,
    max_runtime: String,
    idle_timeout: String,
    #[serde(default)]
    tools: Option<Grants>,
}

fn invalid(message: &str) -> Fault {
    Fault::Invalid(message.into())
}

fn resource_key(source: &str) -> Option<&'static str> {
    let (provider, _) = source.split_once('.')?;
    match provider {
        "github" => Some("repo"),
        "slack" => Some("workspace"),
        "discord" => Some("guild"),
        "linear" => Some("project"),
        _ => None,
    }
}

impl Fields {
    fn read(trigger: &Trigger) -> Result<Self, Fault> {
        if trigger.run.fixed_schedule() {
            return Err(invalid("Use YAML to edit a fixed schedule trigger."));
        }
        if trigger.on.len() != 1 {
            return Err(invalid("Use YAML to edit a trigger with multiple events."));
        }
        let agent = trigger
            .run
            .agent
            .static_agent()
            .ok_or_else(|| invalid("Use YAML to edit named agent choices."))?;
        let (source, rule) = trigger.on.first_key_value().ok_or(Fault::Internal)?;
        let (target_kind, workspace, daemon, cwd) = match &trigger.run.target {
            Target::Workspace { workspace } => ("workspace", workspace.as_str(), "", ""),
            Target::Directory { daemon, cwd, .. } => {
                ("directory", "", daemon.as_str(), cwd.as_str())
            }
        };
        let users = rule.filters.from_users.clone().unwrap_or_default();
        let audience = if users.is_empty() {
            "unchanged"
        } else if users == ["*"] {
            "everyone"
        } else {
            "specific"
        };
        let (continuation, key) = match &trigger.run.continuation {
            Continuation::Scoped(ContinuationMode::Conversation) => ("conversation", ""),
            Continuation::Scoped(ContinuationMode::Key { key }) => ("key", key.as_str()),
            Continuation::Scoped(ContinuationMode::New)
            | Continuation::Legacy(LegacyContinuation::New) => ("new", ""),
            Continuation::Legacy(LegacyContinuation::SameRevision) => ("same_revision", ""),
        };
        let resource = match resource_key(source) {
            Some("repo") => rule.filters.repo.clone(),
            Some("workspace") => rule.filters.workspace.clone(),
            Some("guild") => rule.filters.guild.clone(),
            Some("project") => rule.filters.project.clone(),
            _ => None,
        };
        Ok(Self {
            name: Some(trigger.name.clone()),
            source: source.clone(),
            connection: rule.connection.clone().unwrap_or_default(),
            audience: audience.into(),
            users,
            resource: resource.unwrap_or_default(),
            contains: rule.filters.contains.clone().unwrap_or_default(),
            target_kind: target_kind.into(),
            workspace: workspace.into(),
            daemon: daemon.into(),
            cwd: cwd.into(),
            provider: agent.provider.clone(),
            model: agent.model.clone().unwrap_or_default(),
            mode: agent.mode.clone().unwrap_or_default(),
            thinking: agent.thinking_option_id.clone().unwrap_or_default(),
            continuation: continuation.into(),
            continuation_key: key.into(),
            prompt: trigger.run.prompt.clone(),
            max_runtime: trigger.run.max_runtime.clone(),
            idle_timeout: trigger.run.idle_timeout.clone().unwrap_or_default(),
            tools: Some(trigger.run.tools.clone()),
        })
    }

    fn apply(self, yaml: &str, original: &Trigger) -> Result<String, Fault> {
        let old = Self::read(original)?;
        if yaml.lines().any(has_yaml_comment) {
            return Err(invalid(
                "Use YAML to edit this draft without losing its comments.",
            ));
        }
        if !original.run.tools.is_empty() && yaml.lines().any(has_yaml_reference) {
            return Err(invalid(
                "Use YAML to edit this draft without losing its anchors or aliases.",
            ));
        }
        if !crate::model::SOURCES.contains(&self.source.as_str()) {
            return Err(invalid("Select a supported trigger event."));
        }
        let same = self.source == old.source;
        let direct = direct_source(&self.source);
        let mut rule = if same {
            original.on[&old.source].clone()
        } else {
            EventRule::default()
        };
        let user_filter = resource_key(&self.source).is_some() || self.source == "manual.run";
        let optional = |value: String| (!value.trim().is_empty()).then(|| value.trim().to_owned());
        if direct {
            let slug = self.connection.trim();
            if !valid_slug(slug) {
                return Err(invalid(
                    "Enter the configured connection slug for this service.",
                ));
            }
            if self.audience != "specific"
                || self.users.is_empty()
                || self.users.len() > 128
                || !self.users.iter().all(|id| direct_sender(&self.source, id))
            {
                let message = match self.source.as_str() {
                    "telegram.message" => "Enter 1 to 128 positive numeric Telegram user IDs.",
                    "whatsapp.message" => {
                        "Enter 1 to 128 WhatsApp sender numbers using digits only."
                    }
                    _ => "Enter 1 to 128 lowercase Signal account UUIDs with hyphens.",
                };
                return Err(invalid(message));
            }
            if !self.resource.is_empty() {
                return Err(invalid("Direct messages do not use a resource filter."));
            }
            if !matches!(self.continuation.as_str(), "new" | "conversation")
                || !self.continuation_key.is_empty()
            {
                return Err(invalid(
                    "Choose New agent or Continue for the same sender for direct messages.",
                ));
            }
            if !self
                .tools
                .as_ref()
                .unwrap_or(&original.run.tools)
                .is_empty()
            {
                return Err(invalid("Direct messages do not grant agent chat access."));
            }
            if original.run.reply || !original.run.outputs.is_empty() || !original.inputs.is_empty()
            {
                return Err(invalid(
                    "Remove inputs and replies in YAML before using a direct message event.",
                ));
            }
            if rule.connection.as_deref() != Some(slug) {
                rule = EventRule::default();
            }
            rule.connection = Some(slug.to_owned());
            rule.filters.from_users = Some(self.users);
            rule.filters.contains = optional(self.contains);
        } else if user_filter {
            rule.connection = optional(self.connection);
            rule.filters.contains = optional(self.contains);
            rule.filters.from_users = match self.audience.as_str() {
                "everyone" => Some(vec!["*".into()]),
                "specific" => {
                    let linear = self.source.starts_with("linear.");
                    let valid = |value: &String| {
                        value.len() <= 128
                            && !value.is_empty()
                            && value
                                .bytes()
                                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
                            && (!linear || uuid::Uuid::parse_str(value).is_ok())
                    };
                    if self.users.is_empty()
                        || self.users.len() > 128
                        || !self.users.iter().all(valid)
                    {
                        return Err(invalid(if linear {
                            "Enter one or more Linear user UUIDs."
                        } else {
                            "Enter one or more valid user IDs or logins."
                        }));
                    }
                    Some(self.users)
                }
                "unchanged" if same => rule.filters.from_users,
                "unchanged"
                    if self.source == "manual.run"
                        || self.source == "linear.issue_entered_scope" =>
                {
                    None
                }
                _ => return Err(invalid("Choose an audience for this event.")),
            };
            match resource_key(&self.source) {
                Some("repo") => rule.filters.repo = optional(self.resource),
                Some("workspace") => rule.filters.workspace = optional(self.resource),
                Some("guild") => rule.filters.guild = optional(self.resource),
                Some("project") => rule.filters.project = optional(self.resource),
                _ => (),
            }
            if self.source == "linear.issue_entered_scope" && rule.filters.project.is_none() {
                return Err(invalid("Enter the Linear project for this event."));
            }
        }
        if !same && self.source == "schedule.tick" {
            return Err(invalid(
                "Use the schedule presets or YAML to create the recurrence first.",
            ));
        }
        let mut authored: Yaml =
            serde_yaml::from_str(yaml).map_err(|_| invalid("Invalid YAML."))?;
        if let Some(name) = self.name {
            if !valid_slug(&name) {
                return Err(invalid(
                    "Enter a lowercase trigger name, up to 64 characters.",
                ));
            }
            authored["name"] = Yaml::String(name);
        }
        let encode = |value: Value| serde_yaml::to_value(value).map_err(|_| Fault::Internal);
        let mut events = serde_yaml::Mapping::new();
        let mut rule = serde_yaml::to_value(rule).map_err(|_| Fault::Internal)?;
        trim_defaults(&mut rule);
        events.insert(Yaml::String(self.source), rule);
        authored["on"] = Yaml::Mapping(events);
        let target = match self.target_kind.as_str() {
            "workspace" => json!({"workspace":self.workspace.trim()}),
            "directory" => {
                let mut target = json!({"daemon":self.daemon.trim(),"cwd":self.cwd.trim()});
                if let Some(worktree) = authored["run"]["target"].get("worktree") {
                    target["worktree"] =
                        serde_json::to_value(worktree).map_err(|_| Fault::Internal)?;
                }
                target
            }
            _ => return Err(invalid("Select a target type.")),
        };
        authored["run"]["target"] = encode(target)?;
        let agent = authored["run"]["agent"]
            .as_mapping_mut()
            .ok_or(Fault::Internal)?;
        agent.insert(Yaml::from("provider"), Yaml::from(self.provider.trim()));
        for (key, value) in [
            ("model", self.model),
            ("mode", self.mode),
            ("thinkingOptionId", self.thinking),
        ] {
            if let Some(value) = optional(value) {
                agent.insert(Yaml::from(key), Yaml::from(value));
            } else {
                agent.remove(Yaml::from(key));
            }
        }
        authored["run"]["continuation"] = encode(match self.continuation.as_str() {
            "new" | "conversation" => json!({"mode":self.continuation}),
            "key" => json!({"mode":"key","key":self.continuation_key}),
            "same_revision" if old.continuation == "same_revision" => json!("same_revision"),
            _ => return Err(invalid("Choose a continuation mode.")),
        })?;
        authored["run"]["prompt"] = Yaml::from(self.prompt);
        authored["run"]["max_runtime"] = Yaml::from(self.max_runtime.trim());
        let run = authored["run"].as_mapping_mut().ok_or(Fault::Internal)?;
        if let Some(idle) = optional(self.idle_timeout) {
            run.insert(Yaml::from("idle_timeout"), Yaml::from(idle));
        } else {
            run.remove(Yaml::from("idle_timeout"));
        }
        if let Some(tools) = self.tools {
            if tools.is_empty() {
                run.remove(Yaml::from("tools"));
            } else if tools != original.run.tools {
                run.insert(
                    Yaml::from("tools"),
                    serde_yaml::to_value(tools).map_err(|_| Fault::Internal)?,
                );
            }
        }
        serde_yaml::to_string(&authored).map_err(|_| Fault::Internal)
    }
}

fn trim_defaults(value: &mut Yaml) {
    if let Some(map) = value.as_mapping_mut() {
        map.retain(|key, item| {
            trim_defaults(item);
            !item.is_null()
                && !item.as_mapping().is_some_and(|v| v.is_empty())
                && (key.as_str() == Some("from_users")
                    || !item.as_sequence().is_some_and(|v| v.is_empty()))
        });
    }
}

fn has_yaml_comment(line: &str) -> bool {
    // Conservative: don't reinterpret authored YAML that might contain comments.
    line.starts_with('#') || line.contains(" #") || line.trim_start().starts_with('#')
}

fn has_yaml_reference(line: &str) -> bool {
    // Conservative, like the comment check: keep authored references in YAML view.
    line.as_bytes().windows(2).any(|pair| {
        matches!(pair[0], b'&' | b'*') && (pair[1].is_ascii_alphanumeric() || pair[1] == b'_')
    })
}

pub(super) async fn edit(
    State(s): State<AppState>,
    Path(org): Path<String>,
    headers: HeaderMap,
    outbound: Option<Extension<std::sync::Arc<crate::replies::ReplyWorker>>>,
    Json(draft): Json<Draft>,
) -> Result<impl IntoResponse, Fault> {
    background(move || {
        s.store.require(&org, bearer(&headers)?, "configure")?;
        let original = Trigger::parse_document(&draft.yaml, None).map_err(Fault::Invalid)?;
        if let Some(fields) = draft.fields {
            let name = fields.name.clone().unwrap_or_else(|| original.name.clone());
            let yaml = fields.apply(&draft.yaml, &original)?;
            Trigger::parse_document(&yaml, Some(&name)).map_err(Fault::Invalid)?;
            Ok(Json(json!({"yaml":yaml})))
        } else {
            let fields = Fields::read(&original)?;
            Ok(Json(
                json!({
                    "fields":fields,"sources":crate::model::SOURCES,
                    "connections": {
                        "slack":outbound.as_ref().map(|worker| worker.chat_connections(&org, Provider::Slack)).unwrap_or_default(),
                        "discord":outbound.as_ref().map(|worker| worker.chat_connections(&org, Provider::Discord)).unwrap_or_default(),
                    },
                }),
            ))
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAFT: &str = "name: demo\non: {manual.run: {}}\nrun:\n  target: {workspace: fixture}\n  agent: {provider: codex}\n  prompt: fixture\n";

    #[test]
    fn form_edits_grants_and_preserves_yaml_references() {
        let plain = format!(
            "{DRAFT}  tools:\n    discord: {{connection: chat, actions: [read], channels: [\"123\"]}}\n"
        );
        let original = Trigger::parse("demo", &plain).unwrap();
        let mut fields = Fields::read(&original).unwrap();
        fields
            .tools
            .as_mut()
            .unwrap()
            .get_mut(&Provider::Discord)
            .unwrap()
            .actions
            .push(crate::model::chat_tools::Action::Post);
        let applied = fields.apply(&plain, &original).unwrap();
        let parsed = Trigger::parse("demo", &applied).unwrap();
        assert_eq!(parsed.run.tools[&Provider::Discord].actions.len(), 2);

        let anchored = plain.replace("[\"123\"]", "&channels [\"123\"]");
        let original = Trigger::parse("demo", &anchored).unwrap();
        assert!(
            Fields::read(&original)
                .unwrap()
                .apply(&anchored, &original)
                .unwrap_err()
                .to_string()
                .contains("anchors or aliases")
        );
    }

    #[test]
    fn direct_message_form_requires_exact_senders_and_an_isolated_continuation() {
        let original = Trigger::parse("demo", DRAFT).unwrap();
        for (source, allowed, forbidden) in [
            (
                "telegram.message",
                "4503599627370495",
                ["*", "", "0", "4503599627370496"],
            ),
            (
                "whatsapp.message",
                "15550100111",
                ["*", "", "0", "+15550100111"],
            ),
            (
                "signal.message",
                "a1111111-1111-4111-8111-111111111111",
                [
                    "*",
                    "",
                    "00000000-0000-0000-0000-000000000000",
                    "A1111111-1111-4111-8111-111111111111",
                ],
            ),
        ] {
            let draft = || {
                let mut fields = Fields::read(&original).unwrap();
                fields.source = source.into();
                fields.audience = "specific".into();
                fields.users = vec![allowed.into()];
                fields.connection = "team-inbox".into();
                fields.continuation = "conversation".into();
                fields.contains = "something specific".into();
                fields
            };
            let yaml = draft().apply(DRAFT, &original).unwrap();
            let parsed = Trigger::parse("demo", &yaml).unwrap();
            let roundtrip = Fields::read(&parsed).unwrap();
            assert_eq!(roundtrip.connection, "team-inbox");
            assert_eq!(roundtrip.users, [allowed]);
            assert_eq!(roundtrip.continuation, "conversation");
            assert_eq!(roundtrip.contains, "something specific");
            assert!(roundtrip.resource.is_empty());
            for value in forbidden {
                let mut fields = draft();
                fields.users = vec![value.into()];
                assert!(fields.apply(DRAFT, &original).is_err(), "{source}: {value}");
            }
            let mut fields = draft();
            fields.connection.clear();
            assert!(fields.apply(DRAFT, &original).is_err());
            let mut fields = draft();
            fields.audience = "everyone".into();
            assert!(fields.apply(DRAFT, &original).is_err());
            let mut fields = draft();
            fields.users.clear();
            assert!(fields.apply(DRAFT, &original).is_err());
            let mut fields = draft();
            fields.users = vec![allowed.into(); 129];
            assert!(fields.apply(DRAFT, &original).is_err());
            let mut fields = draft();
            fields.resource = "group".into();
            assert!(fields.apply(DRAFT, &original).is_err());
            for mode in ["key", "same_revision"] {
                let mut fields = draft();
                fields.continuation = mode.into();
                assert!(fields.apply(DRAFT, &original).is_err());
            }
        }
    }

    #[test]
    fn audience_matches_effective_admission() {
        let original = Trigger::parse("demo", DRAFT).unwrap();
        let actor = "11111111-1111-4111-8111-111111111111";
        for (source, audience, matches) in [
            ("github.issue_created", "everyone", true),
            ("linear.comment_created", "everyone", false),
            ("linear.issue_assigned", "specific", true),
        ] {
            let mut fields = Fields::read(&original).unwrap();
            fields.source = source.into();
            fields.audience = audience.into();
            fields.users = vec![actor.into()];
            let yaml = fields.apply(DRAFT, &original).unwrap();
            let compiled = Trigger::parse("demo", &yaml).unwrap();
            let event = serde_json::from_value(json!({"source":source,"actor":actor})).unwrap();
            assert_eq!(compiled.matches(&event), matches);
        }
    }
}
