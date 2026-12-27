//! An explicit goal command never submits a model prompt.
use crate::{LaunchRequest, Provider, ProviderError, process};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::BufReader,
    process::{ChildStdin, ChildStdout},
    time::timeout,
};

async fn call(
    input: &mut ChildStdin,
    output: &mut BufReader<ChildStdout>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, ProviderError> {
    process::write_json(
        input,
        &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
    )
    .await?;
    for _ in 0..128 {
        let mut line = Vec::new();
        if process::read_line(output, &mut line).await? == 0 {
            break;
        }
        let frame: Value = serde_json::from_slice(&line)
            .map_err(|_| ProviderError::Protocol("Invalid Codex goal reply".into()))?;
        if frame["id"] == id && frame["method"].is_null() {
            return frame
                .get("result")
                .cloned()
                .filter(|result| result.is_object())
                .ok_or_else(|| ProviderError::Protocol("Codex rejected the goal command".into()));
        }
    }
    Err(ProviderError::Protocol(
        "Codex did not acknowledge the goal command".into(),
    ))
}

pub async fn clear(request: LaunchRequest) -> Result<bool, ProviderError> {
    if request.provider != Provider::Codex {
        return Err(ProviderError::Unsupported("Codex goal commands"));
    }
    let Some(thread) = request.session_id.as_deref() else {
        return Ok(false);
    };
    if thread.is_empty() || thread.len() > 256 || thread.chars().any(char::is_control) {
        return Err(ProviderError::Protocol(
            "Invalid Codex thread identifier".into(),
        ));
    }
    let mut child = process::spawn_provider(&request, Stdio::null())?;
    let mut input = child.stdin.take().expect("provider spawn pipes stdin");
    let mut output = BufReader::new(child.stdout.take().expect("provider spawn pipes stdout"));
    let result = timeout(Duration::from_secs(10), async {
        call(
            &mut input,
            &mut output,
            1,
            "initialize",
            json!({
                "clientInfo":{"name":"pilsner","version":env!("CARGO_PKG_VERSION")},
                "capabilities":{"experimentalApi":true}
            }),
        )
        .await?;
        process::write_json(
            &mut input,
            &json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        )
        .await?;
        let original = call(
            &mut input,
            &mut output,
            2,
            "thread/read",
            json!({"threadId":thread}),
        )
        .await?;
        if original["thread"]["id"] != thread
            || original["thread"]["cwd"].as_str().map(std::path::Path::new)
                != Some(request.cwd.as_path())
        {
            return Err(ProviderError::Protocol(
                "Codex goal thread does not match the workspace".into(),
            ));
        }
        let cleared = call(
            &mut input,
            &mut output,
            3,
            "thread/goal/clear",
            json!({"threadId":thread,"origin":"user"}),
        )
        .await?;
        cleared["cleared"]
            .as_bool()
            .ok_or_else(|| ProviderError::Protocol("Codex did not confirm the goal command".into()))
    })
    .await;
    drop(input);
    if timeout(Duration::from_secs(1), child.wait()).await.is_err() {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    result.map_err(|_| ProviderError::Timeout)?
}
