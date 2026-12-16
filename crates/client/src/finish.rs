use crate::Client;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

// Node's setTimeout reduces delays above this range to 1 ms.
pub(crate) const MAX_TIMEOUT_MS: u64 = i32::MAX as u64;
const TRANSPORT_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinishStatus {
    Idle,
    Error,
    Permission,
    Timeout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinishReply {
    pub status: FinishStatus,
    pub final_agent: Option<Value>,
    pub error: Option<String>,
    pub last_message: Option<String>,
}

impl Client {
    /// Wait for an agent to settle, need permission, fail, or reach the host's timeout.
    ///
    /// The host resolves the agent ID, unique prefix, or exact title. With no timeout,
    /// wait until the host replies or the connection ends.
    pub async fn wait_for_finish(
        &mut self,
        agent: &str,
        timeout: Option<Duration>,
    ) -> Result<FinishReply> {
        self.finish_request(agent, None, timeout, false).await
    }

    /// Recover a structured run even after the conversation has moved on.
    pub async fn wait_for_run_output(
        &mut self,
        agent: &str,
        timeout: Option<Duration>,
    ) -> Result<FinishReply> {
        ensure!(
            self.info["features"]["pilsnerTurnOutputSchema"] == true,
            "host does not support structured run output"
        );
        self.finish_request(agent, None, timeout, true).await
    }

    /// Observe the accepted message, including holds and withdrawals, without
    /// requesting transcript or permission contents.
    pub async fn wait_for_send(
        &mut self,
        agent: &str,
        message: &str,
        timeout: Duration,
    ) -> Result<FinishReply> {
        ensure!(
            self.info["features"]["pilsnerSendOutcomes"] == true,
            "host does not support send outcomes"
        );
        ensure!(
            !message.is_empty() && message.len() <= 256,
            "invalid message ID"
        );
        self.finish_request(agent, Some(message), Some(timeout), false)
            .await
    }

    async fn finish_request(
        &mut self,
        agent: &str,
        message: Option<&str>,
        timeout: Option<Duration>,
        run_output: bool,
    ) -> Result<FinishReply> {
        ensure!(
            valid_agent_identifier(agent),
            "invalid wait agent identifier"
        );
        let id = Uuid::new_v4().to_string();
        let mut request = json!({"type":"wait_for_finish_request","requestId":id,"agentId":agent});
        if run_output {
            request["pilsnerRunOutput"] = json!(true);
        } else if let Some(message) = message {
            request["pilsnerMessageId"] = json!(message);
        } else if self.info["features"]["pilsnerFinishRecord"] == true {
            request["pilsnerRecord"] = json!(true);
        }
        let deadline = if let Some(duration) = timeout {
            ensure!(
                duration >= Duration::from_millis(1),
                "wait timeout must be at least 1 millisecond"
            );
            let millis = duration.as_nanos().div_ceil(1_000_000);
            ensure!(
                millis <= u128::from(MAX_TIMEOUT_MS),
                "wait timeout must be at most {MAX_TIMEOUT_MS} milliseconds"
            );
            let millis = millis as u64;
            request["timeoutMs"] = json!(millis);
            Some(Duration::from_millis(millis) + TRANSPORT_GRACE)
        } else {
            None
        };
        // Let each transport finish writing before the receive deadline can cancel the wait.
        self.send_session(request)
            .await
            .map_err(|_| anyhow::anyhow!("could not send finish wait request"))?;
        let response = self.receive_finish(&id);
        if let Some(deadline) = deadline {
            tokio::time::timeout(deadline, response)
                .await
                .context("host did not reply to the finish wait before the transport deadline")?
        } else {
            response.await
        }
    }

    async fn receive_finish(&mut self, id: &str) -> Result<FinishReply> {
        loop {
            let frame = self
                .recv()
                .await
                .map_err(|_| anyhow::anyhow!("could not receive finish wait response"))?;
            let m = &frame["message"];
            let p = &m["payload"];
            if frame["type"] != "session" || p["requestId"].as_str() != Some(id) {
                continue;
            }
            match m["type"].as_str() {
                Some("wait_for_finish_response") => return decode_reply(p),
                Some("error" | "rpc_error") => anyhow::bail!("host rejected finish wait request"),
                _ => {}
            }
        }
    }
}

pub(crate) fn valid_agent_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 1024
}

fn decode_reply(payload: &Value) -> Result<FinishReply> {
    let status = match payload["status"].as_str() {
        Some("idle") => FinishStatus::Idle,
        Some("error") => FinishStatus::Error,
        Some("permission") => FinishStatus::Permission,
        Some("timeout") => FinishStatus::Timeout,
        _ => anyhow::bail!("invalid finish wait response status"),
    };
    let final_agent = match payload.get("final") {
        Some(Value::Null) => None,
        Some(value) if value.is_object() => Some(value.clone()),
        _ => anyhow::bail!("invalid finish wait response final agent"),
    };
    Ok(FinishReply {
        status,
        final_agent,
        error: nullable_string(payload, "error")?,
        last_message: nullable_string(payload, "lastMessage")?,
    })
}

fn nullable_string(payload: &Value, field: &str) -> Result<Option<String>> {
    match payload.get(field) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        _ => anyhow::bail!("invalid finish wait response field {field}"),
    }
}
