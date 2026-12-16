//! Permanently remove one inactive agent through the local owner connection.
use crate::{
    Cli, connect_local,
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn rpc_selector(args: &Value) -> Result<&str> {
    ensure!(
        args.as_object().is_some_and(|fields| fields.len() == 1),
        "agent.delete requires exactly one id"
    );
    args["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("agent.delete requires an id"))
}

pub(super) async fn execute(home: &Path, cli: &Cli, id: &str) -> Result<()> {
    let output = cli.output();
    let failure = |code, message| delete_error(output, code, message);
    if cli.host.is_some()
        || Scope::from_env().map_or(true, |scope| scope.is_bound())
        || std::env::var_os("PILSNER_AGENT_SERVER_ID").is_some()
    {
        return Err(failure(
            "AGENT_DELETE_LOCAL_OWNER_REQUIRED",
            "Agent deletion requires a direct local owner; run outside an agent launch context without --host.",
        ));
    }
    if !valid_id(id, 256) {
        return Err(failure(
            "INVALID_AGENT_ID",
            "Supply one agent ID or unique prefix.",
        ));
    }
    let key = cli
        .key
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if !valid_id(&key, 256) {
        return Err(failure(
            "INVALID_DELETE_KEY",
            "Supply a valid operation key.",
        ));
    }
    let mut client = connect_local(home, true).await.map_err(|_| {
        failure(
            "DAEMON_NOT_RUNNING",
            "Could not connect to the local loopback Pilsner daemon.",
        )
    })?;
    if client.info["features"]["pilsnerAgentDelete"] != true {
        return Err(failure(
            "AGENT_DELETE_UNAVAILABLE",
            "The local daemon does not support agent deletion.",
        ));
    }
    let reply = client.request_keyed("agent.delete", json!({"id":id}), &key).await
        .map_err(|error| match error.to_string().as_str() {
            "agent ID prefix is ambiguous" => failure("AMBIGUOUS_AGENT_ID", "Agent ID prefix is ambiguous. Supply a longer ID."),
            "conflicting deletion key" => failure("DELETE_KEY_CONFLICT","The deletion key was used for another selection."),
            "agent not found" => failure("AGENT_NOT_FOUND","No agent matches that ID or prefix."),
            "remove any schedules or heartbeats targeting this agent first" => failure("AGENT_HAS_AUTOMATION", "Check schedules and heartbeats targeting this agent before deleting it."),
            _ => failure("DELETE_AGENT_FAILED", "The local daemon did not confirm deletion. Check for active or dependent work. Retry with the original operation key."),
        })?;
    let canonical = receipt_id(&reply, id).ok_or_else(|| {
        failure(
            "INVALID_DELETE_RECEIPT",
            "The local daemon returned an invalid agent deletion receipt.",
        )
    })?;
    println!("{}", render(output, cli.quiet, canonical));
    Ok(())
}

fn receipt_id<'a>(reply: &'a Value, selector: &str) -> Option<&'a str> {
    if reply.as_object()?.len() != 2 || reply["deletedCount"].as_u64() != Some(1) {
        return None;
    }
    let [id] = reply["agentIds"].as_array()?.as_slice() else {
        return None;
    };
    id.as_str()
        .filter(|id| valid_id(id, 256) && id.starts_with(selector))
}

fn render(output: Output, quiet: bool, id: &str) -> String {
    if quiet {
        id.into()
    } else if matches!(output, Output::Table) {
        "DELETED\n1".into()
    } else {
        structured(output, &json!({"deletedCount":1,"agentIds":[id]}))
    }
}

fn delete_error(output: Output, code: &str, message: &str) -> anyhow::Error {
    match output {
        Output::Table => anyhow::anyhow!(message.to_owned()),
        _ => RenderedError(structured(
            output,
            &json!({"error":{"code":code,"message":message}}),
        ))
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_one_matching_canonical_id() {
        assert_eq!(
            receipt_id(
                &json!({"deletedCount":1,"agentIds":["agt_alpha"]}),
                "agt_al"
            ),
            Some("agt_alpha")
        );
        for reply in [
            json!({"deletedCount":2,"agentIds":["agt_alpha"]}),
            json!({"deletedCount":"1","agentIds":["agt_alpha"]}),
            json!({"deletedCount":1,"agentIds":["agt_else"]}),
            json!({"deletedCount":1,"agentIds":["agt_alpha","agt_beta"]}),
            json!({"deletedCount":1,"agentIds":["agt_alpha\n"]}),
            json!({"deletedCount":1,"agentIds":["agt_alpha"],"extra":true}),
        ] {
            assert!(receipt_id(&reply, "agt_al").is_none(), "{reply}");
        }
    }

    #[test]
    fn receipt_formats_match_the_delete_contract() {
        assert_eq!(render(Output::Table, false, "agt_alpha"), "DELETED\n1");
        assert_eq!(render(Output::Json, true, "agt_alpha"), "agt_alpha");
        assert_eq!(
            serde_json::from_str::<Value>(&render(Output::Json, false, "agt_alpha")).unwrap(),
            json!({"deletedCount":1,"agentIds":["agt_alpha"]})
        );
        assert!(rpc_selector(&json!({"id":"agt_alpha","all":true})).is_err());
    }
}
