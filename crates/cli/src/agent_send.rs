//! Submit once with the caller's launch scope, then optionally observe completion.
use crate::{
    Cli, PromptInput,
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, ensure};
use pilsner_client::{Client, FinishStatus};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(clap::Args)]
pub(super) struct SendPrompt {
    /// Agent ID or unique prefix.
    id: String,
    #[command(flatten)]
    input: PromptInput,
    /// Attribute the message to a local agent in its own workspace.
    #[arg(long, env = "PILSNER_AGENT_ID")]
    from_agent: Option<String>,
    /// During a turn: interrupt (human default), steer (agent default), or queue.
    #[arg(long, visible_alias = "behavior", value_parser = ["queue", "steer", "interrupt"])]
    active_turn_behavior: Option<String>,
    #[arg(long, hide = true)]
    hub_steer_only: bool,
    /// Return the delivery receipt immediately.
    #[arg(long)]
    no_wait: bool,
}

impl SendPrompt {
    pub(super) async fn execute(self, client: &mut Client, cli: &Cli) -> Result<()> {
        let raw = cli.json && cli.output_format.is_none() && !cli.quiet;
        let output = cli.output();
        let result = self.submit(client, cli, raw).await.map_err(|e| {
            if raw || matches!(output, Output::Table) {
                e
            } else {
                RenderedError(structured(
                    output,
                    &json!({
                        "error":{"code":"SEND_FAILED","message":e.to_string()}
                    }),
                ))
                .into()
            }
        })?;
        let text = |key: &str| result[key].as_str().unwrap_or_default();
        if cli.quiet {
            println!("{}", text("agentId"));
        } else if raw {
            crate::print_result(&result, true);
        } else if matches!(output, Output::Table) {
            println!("{:<37}  {:<12}  MESSAGE", "AGENT ID", "STATUS");
            println!(
                "{:<37}  {:<12}  {}",
                text("agentId"),
                text("status"),
                text("message")
            );
        } else {
            println!("{}", structured(output, &result));
        }
        Ok(())
    }

    async fn submit(self, client: &mut Client, cli: &Cli, raw: bool) -> Result<Value> {
        ensure!(valid_id(&self.id, 256), "invalid agent ID or prefix");
        let mut scope = Scope::from_env()?;
        if let Some(source) = self.from_agent {
            ensure!(valid_id(&source, 256), "invalid source agent ID");
            ensure!(
                scope.agent.as_ref().is_none_or(|id| id == &source),
                "source agent does not match launch scope"
            );
            scope.agent = Some(source);
        }
        scope.verify_host(&client.info, cli.host.is_some())?;
        let scoped = client.info["features"]["pilsnerScopedAgentSend"] == true;
        ensure!(
            scoped || (raw && !scope.is_bound() && crate::agent_lifecycle::full_id(&self.id)),
            "update the host to use scoped agent send"
        );
        let (prompt, images) = self.input.resolve()?;
        let default = if scope.agent.is_some() {
            "steer"
        } else if raw {
            "queue"
        } else {
            "interrupt"
        };
        let behavior = self.active_turn_behavior.as_deref().unwrap_or(default);
        let mut args =
            json!({"id":self.id,"prompt":prompt,"images":images,"activeTurnBehavior":behavior});
        if self.hub_steer_only {
            ensure!(
                raw && cli.host.is_none()
                    && !scope.is_bound()
                    && scoped
                    && cli
                        .key
                        .as_deref()
                        .is_some_and(|key| uuid::Uuid::parse_str(key).is_ok())
                    && behavior == "steer"
                    && args["images"].as_array().is_none_or(Vec::is_empty),
                "Hub steering requires a keyed local connector send"
            );
            args["hubSteerOnly"] = json!(true);
        }
        if let Some(source) = &scope.agent {
            args["sourceAgentId"] = json!(source);
            if let Ok(server) = std::env::var("PILSNER_AGENT_SERVER_ID") {
                args["sourceAgentServerId"] = json!(server);
            }
        }
        let (action, request) = if scoped {
            args["legacyReceipt"] = json!(raw);
            ("agent.send.scoped", scope.request(args))
        } else {
            ("agent.send", args)
        };
        let mut receipt = match cli.key.as_deref() {
            Some(key) => client.request_keyed(action, request, key).await?,
            None => client.request(action, request).await?,
        };
        ensure!(
            receipt["accepted"] == true && receipt["messageId"].is_string(),
            "invalid send receipt"
        );
        if !scoped {
            return Ok(receipt);
        }
        let id = receipt["agentId"]
            .as_str()
            .filter(|id| {
                valid_id(id, 256)
                    && id
                        .to_ascii_lowercase()
                        .starts_with(&self.id.to_ascii_lowercase())
            })
            .context("host returned another agent")?;
        if raw {
            receipt.as_object_mut().unwrap().remove("agentId");
            return Ok(receipt);
        }
        if self.no_wait {
            return immediate(id, &receipt);
        }
        let deadline = Duration::from_secs(600);
        let reply = if client.info["features"]["pilsnerSendOutcomes"] == true {
            let message = receipt["messageId"]
                .as_str()
                .context("missing message ID")?;
            client.wait_for_send(id, message, deadline).await
        } else {
            client.wait_for_finish(id, Some(deadline)).await
        }
        .context("message accepted; could not confirm completion, use pilsner wait")?;
        ensure!(
            reply
                .final_agent
                .as_ref()
                .is_some_and(|agent| agent["id"] == id),
            "message accepted; host did not confirm the target agent"
        );
        Ok(finished(id, reply.status, reply.error.as_deref()))
    }
}

fn immediate(id: &str, receipt: &Value) -> Result<Value> {
    if let Some(reason) = receipt["deliveryError"].as_str() {
        return Ok(finished(id, FinishStatus::Error, Some(reason)));
    }
    let (status, message) = match receipt["deliveryStatus"].as_str() {
        Some("queued") => (
            "queued",
            "Message queued for delivery after the current turn ends",
        ),
        None | Some("sent") => ("sent", "Message sent, not waiting for completion"),
        _ => anyhow::bail!("invalid delivery receipt"),
    };
    let mut result = json!({"agentId":id,"status":status,"message":message});
    if let Some(behavior) = receipt.get("activeTurnBehavior") {
        ensure!(
            matches!(behavior.as_str(), Some("queue" | "steer" | "interrupt")),
            "invalid delivery behavior"
        );
        result["activeTurnBehavior"] = behavior.clone();
    }
    Ok(result)
}

fn finished(id: &str, status: FinishStatus, reason: Option<&str>) -> Value {
    // Never forward native error details, permission arguments or responses.
    let (status, message) = match status {
        FinishStatus::Idle => ("completed", "Agent completed processing the message"),
        FinishStatus::Error => (
            "error",
            match reason {
                Some("held") => "Message is held for review",
                Some("withdrawn") => "Message was withdrawn before delivery",
                Some("cancelled") => "Agent stopped before the message completed",
                Some("interrupted") => {
                    "Message outcome is uncertain; inspect the agent before retrying"
                }
                _ => "Agent finished with error",
            },
        ),
        FinishStatus::Permission => ("permission", "Agent is waiting for permission"),
        FinishStatus::Timeout => ("timeout", "Timed out waiting for agent to finish"),
    };
    json!({"agentId":id,"status":status,"message":message})
}
