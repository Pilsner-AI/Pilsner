#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};
use tempfile::TempDir;

fn initialize(protocol: &str) -> Value {
    json!({"jsonrpc":"2.0","id":"init","method":"initialize","params":{
        "protocolVersion":protocol,"capabilities":{},"clientInfo":{"name":"fixture","version":"1"}
    }})
}

fn run(root: &Path, input: &[u8]) -> Vec<Value> {
    let binary = root.join("fake-pilsner");
    fs::write(
        &binary,
        r#"#!/bin/sh
set -eu
test "$1" = --home
test "$3" = --json
test "$4" = --key
test "$6" = rpc
test -z "${PILSNER_HOST-}"
test -z "${PILSNER_PASSWORD-}"
case "$5" in mcp-*) ;; *) exit 53;; esac
test "$#" = 8
test "$8" = -
payload=$(cat)
printf '%s\t%s\n' "$7" "$payload" >> "$2/calls"
if test "$7" = agent.stop; then printf 'private fixture data\n' >&2; exit 45; fi
printf '{"called":"%s","arguments":%s}\n' "$7" "$payload"
"#,
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_pilsner-mcp"))
        .env("PILSNER_HOME", root.join("not-selected"))
        .env("PILSNER_HOST", "not-selected")
        .env("PILSNER_PASSWORD", "not-selected")
        .arg("--home")
        .arg(root)
        .arg("--cli")
        .arg(binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let write = child.stdin.take().unwrap().write_all(input);
    if let Err(err) = write {
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stderr, b"");
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn dispatches_validated_tools_and_does_not_answer_or_dispatch_notifications() {
    let root = TempDir::new().unwrap();
    let frames = [
        initialize("2025-06-18"),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"send_prompt","arguments":{"id":"fixture","prompt":"never dispatch"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"read_agent_timeline","arguments":{"id":"agt_fixture","after":7}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"send_prompt","arguments":{"id":"agt_fixture","prompt":"literal ; $(command) \n"}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"send_prompt","arguments":{"id":"agt_fixture","prompt":"bad","host":"outside"}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"stop_agent","arguments":{"id":"agt_fixture"}}}),
    ];
    let lines: String = frames.into_iter().map(|x| format!("{x}\n")).collect();
    let output = run(root.path(), lines.as_bytes());
    assert_eq!(output.len(), 6);
    assert_eq!(output[0]["result"]["protocolVersion"], "2025-06-18");
    let tools = output[1]["result"]["tools"].as_array().unwrap();
    let send = tools.iter().find(|t| t["name"] == "send_prompt").unwrap();
    assert_eq!(send["inputSchema"]["required"], json!(["id", "prompt"]));
    let timeline = &output[2]["result"]["structuredContent"]["result"];
    assert_eq!(timeline["called"], "agent.logs");
    assert_eq!(timeline["arguments"]["limit"], 100);
    assert_eq!(timeline["arguments"]["after"], 7);
    assert_eq!(
        output[3]["result"]["structuredContent"]["result"]["arguments"]["prompt"],
        "literal ; $(command) \n"
    );
    assert_eq!(output[4]["error"]["code"], -32602);
    assert_eq!(output[5]["result"]["isError"], true);
    assert!(!output[5].to_string().contains("private fixture"));
    let calls = fs::read_to_string(root.path().join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 3);
    assert!(!calls.contains("never dispatch"));
}

#[test]
fn bounds_frames_and_keeps_backward_compatibility() {
    let root = TempDir::new().unwrap();
    let init = initialize("2024-11-05");
    let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"host_status"}});
    let mut input = format!("{init}\nbadJSON\n{req}\n").into_bytes();
    input.extend(std::iter::repeat_n(b'x', 128 * 1024 + 1));
    let output = run(root.path(), &input);
    assert_eq!(output[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(output[1]["error"]["code"], -32700);
    assert_eq!(output[2]["result"]["isError"], false);
    assert!(output[2]["result"].get("structuredContent").is_none());
    assert_eq!(output[3]["error"]["code"], -32600);
}
