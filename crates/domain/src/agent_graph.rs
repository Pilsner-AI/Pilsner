use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentGraphMessage {
    pub id: String,
    pub workspace_id: String,
    pub run_id: Option<String>,
    pub sender_id: String,
    pub recipient_id: String,
    pub body: String,
    pub idempotency_key: String,
    pub created_at: String,
    pub delivered_at: Option<String>,
}

impl AgentGraphMessage {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            [
                &self.id,
                &self.workspace_id,
                &self.sender_id,
                &self.recipient_id
            ]
            .into_iter()
            .chain(self.run_id.iter())
            .all(|value| {
                !value.trim().is_empty()
                    && value.len() <= 256
                    && !value.chars().any(char::is_control)
            }),
            "invalid graph message identity"
        );
        anyhow::ensure!(
            !self.created_at.is_empty()
                && self.created_at.len() <= 128
                && !self.created_at.contains('|')
                && !self.created_at.chars().any(char::is_control)
                && self
                    .delivered_at
                    .as_ref()
                    .is_none_or(|value| value.len() <= 128),
            "invalid graph message timestamp"
        );
        anyhow::ensure!(
            !self.id.is_empty() && !self.workspace_id.is_empty(),
            "graph message identity is required"
        );
        anyhow::ensure!(
            !self.sender_id.is_empty() && !self.recipient_id.is_empty(),
            "graph message participants are required"
        );
        anyhow::ensure!(
            self.sender_id != self.recipient_id,
            "graph messages require distinct participants"
        );
        anyhow::ensure!(
            !self.body.trim().is_empty() && self.body.len() <= 16 * 1024,
            "invalid graph message body"
        );
        anyhow::ensure!(
            !self.idempotency_key.is_empty() && self.idempotency_key.len() <= 256,
            "graph message idempotency key is required"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_self_messages() {
        let message = AgentGraphMessage {
            id: "m".into(),
            workspace_id: "w".into(),
            run_id: None,
            sender_id: "a".into(),
            recipient_id: "a".into(),
            body: "handoff".into(),
            idempotency_key: "key".into(),
            created_at: "now".into(),
            delivered_at: None,
        };
        assert!(message.validate().is_err());
    }
}
