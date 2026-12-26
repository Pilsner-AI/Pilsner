use super::*;
use serde_json::json;

// Never derive Debug or Serialize for a private dispatch payload. Public queue
// projections contain the attachment metadata and image count, not image data.
#[derive(Default)]
pub struct PromptParts {
    pub attachments: Vec<Value>,
    pub images: Vec<Value>,
    pub sender: Option<Value>,
    pub provider_switch: Option<Value>,
    pub output_schema: Option<Value>,
    pub turn_trigger: Option<TurnTrigger>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnTrigger {
    Heartbeat {
        label: String,
    },
    AgentCompletion {
        label: String,
        outcome: String,
        waiting: bool,
        source: String,
    },
}

impl TurnTrigger {
    pub(super) fn event_data(&self, msg: &str) -> Value {
        let (name, label, text) = match self {
            Self::Heartbeat { label } => ("heartbeat", label, "Scheduled heartbeat."),
            Self::AgentCompletion {
                label,
                outcome,
                waiting,
                ..
            } => (
                match outcome.as_str() {
                    "failed" => "agent_errored",
                    "cancelled" => "agent_closed",
                    _ => "agent_finished",
                },
                label,
                if *waiting {
                    "It finished its turn. It still has agents it is waiting on."
                } else if outcome == "failed" {
                    "Its turn failed."
                } else if outcome == "cancelled" {
                    "Its turn was cancelled."
                } else {
                    "It finished its work."
                },
            ),
        };
        json!({
            "type":"tool_call","callId":msg,"name":name,"status":"completed",
            "detail":{"type":"plain_text","label":label,"text":text},"error":null,"turnId":msg
        })
    }
}

pub struct ClaimedPrompt {
    pub id: String,
    pub text: String,
    pub event: Event,
    pub parts: PromptParts,
    pub switch_marker: Option<Event>,
    pub handoff: Option<String>,
}

impl PromptParts {
    pub fn is_empty(&self) -> bool {
        self.attachments.is_empty() && self.images.is_empty()
    }

    pub(super) fn bind(&self, body: &mut Value) -> Result<()> {
        if let Some(trigger) = &self.turn_trigger {
            body.as_array_mut()
                .context("invalid receipt payload")?
                .push(json!({"turnTrigger":trigger}));
        }
        if let Some(schema) = &self.output_schema {
            ensure!(
                schema.is_object() && serde_json::to_vec(schema)?.len() <= 64 * 1024,
                "invalid turn output schema"
            );
            body.as_array_mut()
                .context("invalid receipt payload")?
                .push(json!({"outputSchema":schema}));
        }
        if let Some(target) = &self.provider_switch {
            body.as_array_mut()
                .context("invalid receipt payload")?
                .push(json!({"providerSwitch":target}));
        }
        if let Some(sender) = &self.sender {
            // A renamed agent retains its original message identity.
            body.as_array_mut()
                .context("invalid receipt payload")?
                .push(json!({
                    "sourceAgentId":sender["agentId"], "sourceAgentServerId":sender["serverId"]
                }));
        }
        if !self.is_empty() {
            // Preserve pre-migration digests byte for byte for ordinary prompts.
            // Hash the private payload separately to keep the outer receipt small.
            let mut hash = Sha256::new();
            update_json_digest(&mut hash, &(&self.attachments, &self.images))?;
            body.as_array_mut()
                .context("invalid receipt payload")?
                .push(
                    json!({"promptPartsSha256": base16ct::lower::encode_string(&hash.finalize())}),
                );
        }
        Ok(())
    }

    pub(super) fn insert(
        &self,
        tx: &Transaction<'_>,
        id: &str,
        agent: &str,
        text: &str,
        client_id: Option<&str>,
    ) -> Result<()> {
        ensure!(
            !text.trim().is_empty() || !self.is_empty(),
            "prompt is empty"
        );
        tx.execute(
            "INSERT INTO queue(id,agent_id,prompt,client_id,attachments,sender,provider_switch,output_schema,turn_trigger) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                id,
                agent,
                text,
                client_id,
                serde_json::to_string(&self.attachments)?,
                self.sender.as_ref().map(serde_json::to_string).transpose()?,
                self.provider_switch.as_ref().map(serde_json::to_string).transpose()?,
                self.output_schema.as_ref().map(serde_json::to_string).transpose()?,
                self.turn_trigger.as_ref().map(serde_json::to_string).transpose()?,
            ],
        )?;
        if !self.images.is_empty() {
            tx.execute(
                "INSERT INTO queue_images(message_id,image_count,images) VALUES(?1,?2,?3)",
                params![
                    id,
                    i64::try_from(self.images.len())?,
                    serde_json::to_string(&self.images)?
                ],
            )?;
        }
        check_budget(tx, agent)
    }
}

// Charge escaped wire text as well as private payloads. An over-budget edit or
// insert rolls back with its receipt and any queue revision changes.
pub(super) fn check_budget(tx: &Transaction<'_>, agent: &str) -> Result<()> {
    let bytes: i64 = tx.query_row(
        "SELECT coalesce(sum(octet_length(json_quote(q.prompt)) + octet_length(q.attachments) + coalesce(octet_length(q.sender),0)
            + coalesce(octet_length(i.images),0) + coalesce(octet_length(q.provider_switch),0)
            + coalesce(octet_length(q.output_schema),0) + coalesce(octet_length(q.turn_trigger),0)),0)
         FROM queue q LEFT JOIN queue_images i ON i.message_id=q.id
         WHERE q.agent_id=?1 AND q.dispatch!='imported'",
        [agent],
        |r| r.get(0),
    )?;
    ensure!(bytes <= 32 * 1024 * 1024, "queue payload limit exceeded");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_receipt_keeps_the_existing_attachment_digest() -> Result<()> {
        let parts = PromptParts {
            attachments: vec![json!({"type":"context"})],
            ..Default::default()
        };
        let mut receipt = json!([]);
        parts.bind(&mut receipt)?;
        assert_eq!(
            receipt,
            json!([{"promptPartsSha256":"2c8c00345e90da1209369b70beb6fd77be81a39c21b5ba4bc8da29dd85f89e54"}]),
        );
        Ok(())
    }
}
