//! Client for the opt-in Hub completion capability.
use super::{Connector, Job, now};
use anyhow::{Result, anyhow, ensure};
use reqwest::{StatusCode, Url, header};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const VERSION: &str = "2025-11-25";
const TOOL: &str = "finish_execution";
const OUTPUT_ID: &str = "urn:paseo:hub:finish-execution-output";
const MAX_REPLY_BYTES: usize = 32 * 1024;
const MCP_TIMEOUT: Duration = Duration::from_secs(4);

pub(super) struct Capability {
    endpoint: Url,
    token: String,
    session: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    path: String,
    token: String,
}

impl Capability {
    pub(super) fn from_job(
        connector: &Connector,
        job: &Job,
        session: bool,
    ) -> Result<Option<Self>> {
        let (expected, unexpected) = if session {
            (&job.session_mcp, &job.execution_mcp)
        } else {
            (&job.execution_mcp, &job.session_mcp)
        };
        ensure!(unexpected.is_none(), "unexpected Hub MCP capability scope");
        let Some(offer) = expected.clone() else {
            return Ok(None);
        };
        let offer: Offer = serde_json::from_value(offer)
            .map_err(|_| anyhow!("invalid Hub execution MCP capability"))?;
        let expected = if session {
            let id = offer
                .path
                .strip_prefix("/agent-sessions/")
                .and_then(|path| path.strip_suffix("/mcp"))
                .and_then(|id| uuid::Uuid::parse_str(id).ok())
                .filter(|id| *id != job.run_id)
                .ok_or_else(|| anyhow!("invalid Hub session MCP endpoint"))?;
            format!("/agent-sessions/{id}/mcp")
        } else {
            format!("/agent-executions/{}/mcp", job.run_id)
        };
        ensure!(
            job.agent_id.is_none()
                && offer.path == expected
                && valid_token(&offer.token)
                && offer.token != connector.bearer
                && offer.token != job.lease_token,
            "invalid Hub execution MCP capability"
        );
        let endpoint = connector
            .hub
            .join(&expected)
            .map_err(|_| anyhow!("invalid Hub execution MCP endpoint"))?;
        ensure!(
            endpoint.origin() == connector.hub.origin(),
            "invalid Hub execution MCP origin"
        );
        Ok(Some(Self {
            endpoint,
            token: offer.token,
            session,
        }))
    }
}

fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) enum Completion {
    Finished,
    InvalidOutput,
}

#[derive(Debug)]
enum ExchangeError {
    Transport,
    Invalid,
    Refused,
}

fn transient(error: &reqwest::Error) -> ExchangeError {
    if error.is_timeout() || error.is_connect() || error.is_request() || error.is_body() {
        ExchangeError::Transport
    } else {
        ExchangeError::Invalid
    }
}

async fn exchange(
    connector: &Connector,
    capability: &Capability,
    body: &Value,
    id: Option<u64>,
    remaining: Duration,
) -> Result<Value, ExchangeError> {
    let mut request = connector
        .http
        .post(capability.endpoint.clone())
        .timeout(MCP_TIMEOUT.min(remaining))
        .bearer_auth(&capability.token)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .json(body);
    if id != Some(1) {
        request = request.header("mcp-protocol-version", VERSION);
    }
    let mut response = request.send().await.map_err(|error| transient(&error))?;
    if let Some(id) = id {
        let status = response.status();
        match status.as_u16() {
            200 => {}
            408 | 502 | 503 | 504 => return Err(ExchangeError::Transport),
            _ => return Err(ExchangeError::Refused),
        }
        if !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
            })
        {
            return Err(ExchangeError::Invalid);
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_REPLY_BYTES as u64)
        {
            return Err(ExchangeError::Invalid);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| transient(&error))? {
            if chunk.len() > MAX_REPLY_BYTES - bytes.len() {
                return Err(ExchangeError::Invalid);
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut response: Value =
            serde_json::from_slice(&bytes).map_err(|_| ExchangeError::Invalid)?;
        if response["jsonrpc"] != "2.0" || response["id"] != id || response.get("error").is_some() {
            return Err(ExchangeError::Invalid);
        }
        response
            .as_object_mut()
            .and_then(|object| object.remove("result"))
            .filter(Value::is_object)
            .ok_or(ExchangeError::Invalid)
    } else if response.status() == StatusCode::ACCEPTED
        && response.content_length().is_none_or(|len| len == 0)
    {
        if response
            .chunk()
            .await
            .map_err(|error| transient(&error))?
            .is_some()
        {
            return Err(ExchangeError::Invalid);
        }
        Ok(Value::Null)
    } else {
        Err(ExchangeError::Refused)
    }
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn expected_schema(schema: Option<&Value>, session: bool) -> Value {
    let mut expected = json!({"type":"object","properties":{},"additionalProperties":false});
    if let Some(schema) = schema {
        let mut schema = schema.clone();
        if schema.get("$id").is_none() {
            schema["$id"] = json!(OUTPUT_ID);
        }
        expected["properties"]["output"] = schema;
        expected["required"] = json!(["output"]);
    }
    if session {
        expected["properties"]["executionId"] = json!({
            "type":"string","format":"uuid",
            "description":"Execution ID supplied with the request prompt.",
        });
        if let Some(required) = expected["required"].as_array_mut() {
            required.push(json!("executionId"));
        } else {
            expected["required"] = json!(["executionId"]);
        }
    }
    expected
}

fn completion(result: &Value) -> Result<Completion> {
    if result["isError"] == true && result["_meta"]["pilsnerError"] == "invalid_output" {
        return Ok(Completion::InvalidOutput);
    }
    ensure!(
        result.get("isError").is_none_or(|error| error == false)
            && result["content"] == json!([{"type":"text","text":"Execution finished"}]),
        "Hub execution MCP completion was not confirmed"
    );
    Ok(Completion::Finished)
}

async fn check(connector: &Connector, job: &Job) -> Result<Duration> {
    connector.check_registration().await?;
    let remaining = job.deadline_ms.saturating_sub(now());
    ensure!(remaining > 0, "job deadline has passed");
    Ok(Duration::from_millis(remaining as u64))
}

pub(super) async fn finish(
    connector: &Connector,
    job: &Job,
    agent: &str,
    capability: &Capability,
    output: Option<Value>,
) -> Result<Completion> {
    let discovery_error = |_| anyhow!("Hub execution MCP negotiation was not confirmed");
    let initialize = rpc(
        1,
        "initialize",
        json!({
            "protocolVersion":VERSION,"capabilities":{},
            "clientInfo":{"name":"pilsner-hub-connector","version":env!("CARGO_PKG_VERSION")}
        }),
    );
    let hello = exchange(
        connector,
        capability,
        &initialize,
        Some(1),
        check(connector, job).await?,
    )
    .await
    .map_err(discovery_error)?;
    ensure!(
        hello["protocolVersion"] == VERSION && hello["capabilities"]["tools"].is_object(),
        "Hub execution MCP protocol was not negotiated"
    );
    let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    exchange(
        connector,
        capability,
        &ready,
        None,
        check(connector, job).await?,
    )
    .await
    .map_err(discovery_error)?;
    let list = rpc(2, "tools/list", json!({}));
    let discovered = exchange(
        connector,
        capability,
        &list,
        Some(2),
        check(connector, job).await?,
    )
    .await
    .map_err(discovery_error)?;
    ensure!(
        discovered["tools"].as_array().is_some_and(|tools| {
            tools.len() == 1
                && tools[0]["name"] == TOOL
                && tools[0]["inputSchema"]
                    == expected_schema(job.output_schema.as_ref(), capability.session)
        }),
        "Hub execution MCP tool schema does not match the job"
    );

    check(connector, job).await?;
    connector
        .report(job, "running", Some(agent), false, None)
        .await?;
    let mut arguments = output.map_or_else(|| json!({}), |output| json!({"output":output}));
    if capability.session {
        arguments["executionId"] = json!(job.run_id);
    }
    let call = rpc(3, "tools/call", json!({"name":TOOL,"arguments":arguments}));
    let remaining = check(connector, job).await?;
    let response = match exchange(connector, capability, &call, Some(3), remaining).await {
        Err(ExchangeError::Transport) => {
            tokio::time::sleep(Duration::from_millis(125)).await;
            // The first request may already have finished the job. Only Hub can
            // check the original lease once the receipt has been committed.
            exchange(
                connector,
                capability,
                &call,
                Some(3),
                check(connector, job).await?,
            )
            .await
        }
        outcome => outcome,
    }
    .map_err(|_| anyhow!("Hub execution MCP completion was not confirmed"))?;
    completion(&response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_capability_and_output_contract() {
        assert!(valid_token(&"ab01".repeat(16)));
        assert!(!valid_token(&"AB01".repeat(16)));
        assert!(!valid_token(&"ab01".repeat(15)));
        let schema = json!({"type":"object","properties":{}});
        assert_eq!(
            expected_schema(Some(&schema), false)["properties"]["output"]["$id"],
            OUTPUT_ID
        );
        assert_eq!(expected_schema(None, false)["properties"], json!({}));
    }

    #[test]
    fn only_explicit_validation_marker_is_definitive() {
        assert!(matches!(
            completion(&json!({"isError":true,"_meta":{"pilsnerError":"invalid_output"}})),
            Ok(Completion::InvalidOutput)
        ));
        assert!(
            completion(
                &json!({"isError":true,"content":[{"type":"text","text":"Execution finished"}]})
            )
            .is_err()
        );
        assert!(completion(&json!({"content":[{"type":"text","text":"Other output"}]})).is_err());
        assert!(matches!(
            completion(&json!({"content":[{"type":"text","text":"Execution finished"}]})),
            Ok(Completion::Finished)
        ));
    }
}
