use super::{Continuation, ContinuationMode, Event, InputKind, LegacyContinuation, Trigger};
use crate::replies::ReplyTarget;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const MAX_KEY: usize = 512;

pub(crate) struct Binding {
    pub(crate) reuse: bool,
    pub(crate) key: Option<String>,
    pub(crate) scoped: bool,
}

impl Trigger {
    pub(super) fn validate_continuation(&self) -> Result<(), String> {
        if let Continuation::Scoped(ContinuationMode::Key { key }) = &self.run.continuation {
            if key.trim().is_empty() || key.len() > 4096 || key.chars().any(char::is_control) {
                return Err("run.continuation.key requires a nonempty key template".into());
            }
            self.key_template(key, None)?;
            if !key.contains("${{") && key.chars().count() > MAX_KEY {
                return Err(
                    "run.continuation.key must evaluate to 1 to 512 printable characters".into(),
                );
            }
        }
        Ok(())
    }

    pub(crate) fn continuation(
        &self,
        event: &Event,
        target: Option<&ReplyTarget>,
        run_id: &str,
    ) -> Result<Binding, String> {
        let chat = super::chat_source(&event.source);
        let mode = match &self.run.continuation {
            Continuation::Legacy(mode) => {
                return Ok(Binding {
                    reuse: *mode == LegacyContinuation::SameRevision
                        && (!chat || event.chat.is_some()),
                    key: chat.then(|| {
                        event
                            .chat
                            .as_ref()
                            .map_or_else(|| format!("unbound:{run_id}"), |chat| chat.key.clone())
                    }),
                    scoped: false,
                });
            }
            Continuation::Scoped(mode) => mode,
        };
        let key = match mode {
            ContinuationMode::New => None,
            ContinuationMode::Conversation => {
                conversation(event, target).map(|identity| storage_key("conversation", identity))
            }
            ContinuationMode::Key { key } => {
                let inputs = self.resolve_inputs(event)?;
                let evaluated = self.key_template(key, Some(&inputs))?;
                if evaluated.trim().is_empty()
                    || evaluated.chars().count() > MAX_KEY
                    || evaluated.chars().any(char::is_control)
                {
                    return Err(
                        "run.continuation.key must evaluate to 1 to 512 printable characters"
                            .into(),
                    );
                }
                Some(storage_key("key", json!(evaluated)))
            }
        };
        Ok(Binding {
            reuse: key.is_some(),
            key,
            scoped: true,
        })
    }

    fn key_template(
        &self,
        template: &str,
        inputs: Option<&BTreeMap<&str, Value>>,
    ) -> Result<String, String> {
        let mut value = String::new();
        let mut rest = template;
        while let Some((before, expression)) = rest.split_once("${{") {
            value.push_str(before);
            let (expression, after) = expression
                .split_once("}}")
                .ok_or("unterminated run.continuation.key expression")?;
            let name = expression
                .trim()
                .strip_prefix("paseo.inputs.")
                .or_else(|| expression.trim().strip_prefix("pilsner.inputs."))
                .filter(|name| {
                    self.inputs
                        .get(*name)
                        .is_some_and(|input| matches!(input.kind, InputKind::String))
                })
                .ok_or("run.continuation.key expressions must reference a declared string input")?;
            if let Some(inputs) = inputs {
                let input = inputs
                    .get(name)
                    .and_then(Value::as_str)
                    .ok_or("run.continuation.key requires a string input")?;
                value.push_str(input);
            }
            rest = after;
        }
        value.push_str(rest);
        Ok(value)
    }
}

fn conversation(event: &Event, target: Option<&ReplyTarget>) -> Option<Value> {
    if let Some(chat) = &event.chat {
        return Some(json!(["chat", chat.key]));
    }
    let connection = event.connection.as_deref()?;
    match target? {
        ReplyTarget::Github {
            owner,
            repo,
            number,
        } if event.source.starts_with("github.") => Some(json!([
            "github",
            connection,
            owner.to_ascii_lowercase(),
            repo.to_ascii_lowercase(),
            number
        ])),
        ReplyTarget::Linear { issue, .. } if event.source.starts_with("linear.") => {
            Some(json!(["linear", connection, issue]))
        }
        _ => None,
    }
}

fn storage_key(kind: &str, identity: Value) -> String {
    format!(
        "{kind}:{}",
        base16ct::lower::encode_string(&Sha256::digest(identity.to_string()))
    )
}
