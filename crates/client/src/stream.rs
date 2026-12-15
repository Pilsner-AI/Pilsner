use crate::Client;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fmt, time::Duration};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

const PAGE: usize = 250;
const QUIET_RECONCILE: Duration = Duration::from_secs(30);

/// The connection failed during a read-only agent stream; it can be resumed on the same host.
#[derive(Debug)]
pub struct AgentStreamDisconnected;
impl fmt::Display for AgentStreamDisconnected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("agent stream disconnected")
    }
}
impl std::error::Error for AgentStreamDisconnected {}

impl Client {
    /// Stream the agent's durable events through settlement. On a disconnect, connect
    /// to the same host and resume with the last successfully emitted sequence.
    pub async fn stream_agent(
        &mut self,
        agent: &str,
        cursor: &mut i64,
        mut emit: impl FnMut(&Value) -> Result<()>,
    ) -> Result<Value> {
        ensure!(
            !agent.is_empty() && *cursor >= 0,
            "invalid agent stream cursor"
        );
        let ack = self
            .stream_request("watch", json!({"id":agent}), &mut |_| {})
            .await?;
        ensure!(
            ack["subscribed"] == true,
            "host did not subscribe to agent events"
        );

        loop {
            // Subscribe before querying durable state. Frames received while an RPC is
            // in flight are coalesced into a high-water hint, never buffered as rows.
            let baseline = *cursor;
            let mut wake = Wake::default();
            let mut observe = |frame: &Value| {
                if let Some(row) = live_row(frame, agent) {
                    wake.record(row, baseline);
                }
            };
            let state = self
                .stream_request("agent.get", json!({"id":agent}), &mut observe)
                .await?;
            let status = state["status"]
                .as_str()
                .context("invalid agent stream state")?;
            let mut changed = false;
            loop {
                let page = self
                    .stream_request(
                        "agent.logs",
                        json!({"id":agent,"after":*cursor,"limit":PAGE}),
                        &mut observe,
                    )
                    .await?;
                let rows = page.as_array().context("invalid agent timeline")?;
                ensure!(rows.len() <= PAGE, "oversized agent timeline page");
                for row in rows {
                    let seq = row["seq"]
                        .as_i64()
                        .context("missing agent event sequence")?;
                    ensure!(
                        seq > *cursor && row["agentId"] == agent,
                        "invalid agent timeline row"
                    );
                    emit(row)?;
                    *cursor = seq;
                    changed |= state_changed(row);
                }
                if rows.len() < PAGE {
                    break;
                }
            }
            if !matches!(status, "initializing" | "running") {
                return Ok(state);
            }
            if changed || wake.refresh || wake.newest > *cursor {
                continue;
            }

            // A quiet connection still needs a bounded liveness check and a
            // chance to notice state changes from older hosts.
            let mut quiet_deadline = Instant::now() + QUIET_RECONCILE;
            while let Ok(frame) = timeout_at(quiet_deadline, self.recv()).await {
                let frame = frame.context(AgentStreamDisconnected)?;
                let Some(row) = live_row(&frame, agent) else {
                    continue;
                };
                let Some(seq) = row["seq"].as_i64() else {
                    if state_changed(row) {
                        break;
                    }
                    continue;
                };
                if seq <= *cursor {
                    continue;
                }
                if cursor.checked_add(1) != Some(seq) || state_changed(row) {
                    break;
                }
                emit(row)?;
                *cursor = seq;
                quiet_deadline = Instant::now() + QUIET_RECONCILE;
            }
        }
    }

    async fn stream_request(
        &mut self,
        action: &str,
        args: Value,
        observe: &mut impl FnMut(&Value),
    ) -> Result<Value> {
        let key = Uuid::new_v4().to_string();
        self.request_observing(action, args, &key, observe)
            .await
            .context(AgentStreamDisconnected)?
    }
}

#[derive(Default)]
struct Wake {
    newest: i64,
    refresh: bool,
}

impl Wake {
    fn record(&mut self, row: &Value, baseline: i64) {
        if let Some(seq) = row["seq"].as_i64() {
            self.newest = self.newest.max(seq);
            if seq > baseline {
                self.refresh |= state_changed(row);
            }
        } else {
            self.refresh |= state_changed(row);
        }
    }
}

fn live_row<'a>(frame: &'a Value, agent: &str) -> Option<&'a Value> {
    let msg = &frame["message"];
    let row = &msg["payload"];
    (frame["type"] == "session" && msg["type"] == "pilsner.event" && row["agentId"] == agent)
        .then_some(row)
}

fn state_changed(row: &Value) -> bool {
    matches!(
        row["kind"].as_str(),
        Some("completed" | "failed" | "cancelled" | "interrupted" | "queue_changed" | "rewind")
    )
}
