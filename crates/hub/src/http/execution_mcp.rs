//! Stateless MCP endpoints for execution and session capabilities.
use super::{AppState, background, execution_mcp_chat as chat};
use crate::{
    project_grants::ProjectGrants,
    step_output,
    store::{Fault, execution_mcp::Scope, now_ms},
};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

const VERSION: &str = "2025-11-25";
const VERSIONS: &[&str] = &["2025-03-26", "2025-06-18", VERSION];
const TOOL: &str = "finish_execution";
const OUTPUT_ID: &str = "urn:paseo:hub:finish-execution-output";
const MAX_BODY: usize = 128 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    jsonrpc: String,
    #[serde(default, deserialize_with = "present")]
    id: Option<Value>,
    method: String,
    #[serde(default, deserialize_with = "present")]
    params: Option<Value>,
}

fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

fn decode(body: &[u8]) -> Result<Request, i64> {
    let request: Request = serde_json::from_slice(body).map_err(|error| {
        if error.is_syntax() || error.is_eof() {
            -32700
        } else {
            -32600
        }
    })?;
    if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{')
        || request.jsonrpc != "2.0"
        || !short(&request.method)
        || request
            .params
            .as_ref()
            .is_some_and(|params| !params.is_object())
        || request.id.as_ref().is_some_and(|id| {
            !id.as_str().is_some_and(short)
                && !id.as_i64().is_some_and(|n| n.unsigned_abs() < (1 << 53))
        })
    {
        return Err(-32600);
    }
    Ok(request)
}

fn short(text: &str) -> bool {
    !text.is_empty() && text.len() <= 128 && !text.chars().any(char::is_control)
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let token = single(headers, "authorization")?.strip_prefix("Bearer ")?;
    (!token.is_empty()
        && token.len() <= 1024
        && token
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b','))
    .then_some(token)
}

fn json_content(headers: &HeaderMap) -> bool {
    single(headers, "content-type").is_some_and(|value| {
        let mut fields = value.split(';').map(str::trim);
        fields
            .next()
            .is_some_and(|mime| mime.eq_ignore_ascii_case("application/json"))
            && fields.all(|part| part.eq_ignore_ascii_case("charset=utf-8"))
    })
}

fn limited(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn http_error(status: StatusCode, error: &'static str) -> Response {
    let mut response = (status, Json(json!({"error":error}))).into_response();
    if status == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    limited(response)
}

fn reply(id: Value, result: Value) -> Response {
    limited(Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response())
}

fn rpc_error(status: StatusCode, id: Value, code: i64, message: &'static str) -> Response {
    limited(
        (
            status,
            Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})),
        )
            .into_response(),
    )
}

fn tool_result(text: &'static str, failed: bool) -> Value {
    let mut result = json!({"content":[{"type":"text","text":text}]});
    if failed {
        result["isError"] = json!(true);
    }
    result
}

fn schema_definition(schema: Option<Value>) -> Value {
    let mut input = json!({"type":"object","properties":{},"additionalProperties":false});
    let description = if let Some(mut schema) = schema {
        if schema.get("$id").is_none() {
            schema["$id"] = json!(OUTPUT_ID);
        }
        input["properties"]["output"] = schema;
        input["required"] = json!(["output"]);
        "Completes this execution and records the configured structured output."
    } else {
        "Completes this execution and records its optional structured output."
    };
    json!({"name":TOOL,"description":description,"inputSchema":input})
}

fn fields(params: &Value, allowed: &[&str]) -> bool {
    params.as_object().is_some_and(|object| {
        object.iter().all(|(key, value)| {
            if key == "_meta" {
                value.is_object()
            } else {
                allowed.contains(&key.as_str())
            }
        })
    })
}

fn initialize(params: &Value) -> bool {
    fields(params, &["protocolVersion", "capabilities", "clientInfo"])
        && params["protocolVersion"].as_str().is_some_and(short)
        && params["capabilities"].is_object()
        && params["clientInfo"]["name"].as_str().is_some_and(short)
        && params["clientInfo"]["version"].as_str().is_some_and(short)
}

fn output(schema: Option<&Value>, args: Option<&Value>) -> Result<Option<Value>, ()> {
    match (schema, args) {
        (None, None) => Ok(None),
        (None, Some(args)) if args.as_object().is_some_and(|object| object.is_empty()) => Ok(None),
        (Some(schema), Some(args)) if args.as_object().is_some_and(|object| object.len() == 1) => {
            let output = args.get("output").ok_or(())?;
            if step_output::accepts(schema, output) {
                Ok(Some(output.clone()))
            } else {
                Err(())
            }
        }
        _ => Err(()),
    }
}

pub(super) async fn handle(
    State(state): State<AppState>,
    Extension(grants): Extension<ProjectGrants>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(state, grants, id, headers, body, false).await
}

pub(super) async fn handle_session(
    State(state): State<AppState>,
    Extension(grants): Extension<ProjectGrants>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(state, grants, id, headers, body, true).await
}

pub(super) async fn handle_trigger(
    State(state): State<AppState>,
    Path(root): Path<String>,
    outbound: Option<Extension<std::sync::Arc<crate::replies::ReplyWorker>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(token) = bearer(&headers).map(str::to_owned) else {
        return http_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if body.len() > MAX_BODY {
        return http_error(StatusCode::PAYLOAD_TOO_LARGE, "request_too_large");
    }
    if !json_content(&headers) {
        return http_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "expected_json");
    }
    let protocol = single(&headers, "mcp-protocol-version");
    if headers.contains_key("mcp-protocol-version")
        && !protocol.is_some_and(|version| VERSIONS.contains(&version))
    {
        return http_error(StatusCode::BAD_REQUEST, "unsupported_protocol_version");
    }
    let request = match decode(&body) {
        Ok(request) => request,
        Err(code) => {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                code,
                "Invalid request",
            );
        }
    };
    if request.id.is_none() && request.method != "notifications/initialized" {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            Value::Null,
            -32600,
            "Request ID required",
        );
    }
    let store = state.store;
    let active = {
        let (db, root, token) = (store.clone(), root.clone(), token.clone());
        background(move || db.trigger_capability(&root, &token, now_ms())).await
    };
    let cap = match active {
        Ok(active) => active,
        Err(Fault::Unauthorized) => return http_error(StatusCode::UNAUTHORIZED, "unauthorized"),
        Err(Fault::Conflict(_)) => return http_error(StatusCode::CONFLICT, "execution_not_live"),
        Err(_) => return http_error(StatusCode::INTERNAL_SERVER_ERROR, "execution_unavailable"),
    };
    let params = request.params.unwrap_or_else(|| json!({}));
    let Some(id) = request.id else {
        return limited(StatusCode::ACCEPTED.into_response());
    };
    let link = outbound.as_ref().and_then(|worker| {
        let has_post = cap.tools.iter().any(|(provider, grant)| {
            grant
                .actions
                .contains(&crate::model::chat_tools::Action::Post)
                && worker.has_chat_sender(
                    &crate::store::trigger_chat_posts::Scope {
                        org: cap.org.clone(),
                        grant: grant.clone(),
                    },
                    *provider,
                )
        });
        (cap.has_agent && has_post)
            .then(|| worker.chat_run_link(&cap.org, &cap.execution))
            .flatten()
    });
    match request.method.as_str() {
        "initialize" if initialize(&params) => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            if protocol.is_some_and(|version| version != asked) {
                return http_error(StatusCode::BAD_REQUEST, "inconsistent_protocol_version");
            }
            let version = if VERSIONS.contains(&asked) {
                asked
            } else {
                VERSION
            };
            let mut result = json!({"protocolVersion":version,"capabilities":{"tools":{}},
                "serverInfo":{"name":"pilsner-hub-trigger","version":"1.0.0"}});
            if let Some(url) = link {
                result["instructions"] = json!(format!("Open in Pilsner: {url}"));
            }
            reply(id, result)
        }
        "ping" if fields(&params, &[]) => reply(id, json!({})),
        "tools/list" if fields(&params, &[]) => {
            let execution = json!({"type":"string","format":"uuid",
                "description":"Execution ID supplied in the prompt."});
            let mut finish = schema_definition(None);
            finish["inputSchema"]["properties"]["executionId"] = execution.clone();
            finish["inputSchema"]["required"] = json!(["executionId"]);
            let mut tools = vec![finish];
            if cap.reply_available() {
                tools.push(json!({"name":"reply","description":"Send text to this arrival's reply destination.",
                    "inputSchema":{"type":"object","properties":{"executionId":execution,
                        "content":{"type":"string","minLength":1}},"required":["executionId","content"],"additionalProperties":false}}));
            }
            if let Some(Extension(outbound)) = outbound
                && !cap.finished
            {
                let available = cap
                    .tools
                    .into_iter()
                    .filter(|(provider, grant)| {
                        let scope = crate::store::trigger_chat_posts::Scope {
                            org: cap.org.clone(),
                            grant: grant.clone(),
                        };
                        outbound.has_chat_sender(&scope, *provider)
                    })
                    .collect();
                tools.extend(chat::definitions(&available, link.as_deref()));
            }
            reply(id, json!({"tools":tools}))
        }
        "tools/call" if fields(&params, &["name", "arguments"]) => {
            let args = &params["arguments"];
            let Some(execution) = args["executionId"]
                .as_str()
                .filter(|id| uuid::Uuid::parse_str(id).is_ok())
            else {
                return reply(
                    id,
                    tool_result("Execution is not live in this agent session.", true),
                );
            };
            let execution = execution.to_owned();
            let result = match params["name"].as_str() {
                Some(TOOL) if args.as_object().is_some_and(|args| args.len() == 1) => {
                    background(move || {
                        store.finish_trigger_execution(&root, &token, &execution, now_ms())
                    })
                    .await
                    .map(|_| "Execution finished")
                }
                Some("reply") if args.as_object().is_some_and(|args| args.len() == 2) => {
                    let Some(body) = args["content"].as_str().map(str::to_owned) else {
                        return reply(id, tool_result("Reply text is required.", true));
                    };
                    let request_id = id.to_string();
                    background(move || {
                        store.queue_trigger_reply(
                            &root,
                            &token,
                            &execution,
                            &request_id,
                            &body,
                            now_ms(),
                        )
                    })
                    .await
                    .and_then(|status| match status.as_str() {
                        "sent" => Ok("Reply delivered"),
                        "failed" | "uncertain" => {
                            Err(Fault::Conflict("Reply delivery was not confirmed".into()))
                        }
                        _ => Ok("Reply queued; delivery is pending"),
                    })
                }
                Some(name) if let Some(tool) = chat::Tool::from_name(name) => {
                    let result = chat::call(
                        tool,
                        chat::Call {
                            store,
                            outbound: outbound.as_ref().map(|extension| extension.0.as_ref()),
                            root,
                            token,
                            execution,
                            request_id: id.to_string(),
                            args: args.clone(),
                        },
                    )
                    .await;
                    return match result {
                        Ok(value) => reply(
                            id,
                            json!({"content":[{"type":"text","text":value.to_string()}],
                            "structuredContent":value}),
                        ),
                        Err(Fault::Conflict(message) | Fault::Invalid(message)) => reply(
                            id,
                            json!({
                            "isError":true,"content":[{"type":"text","text":message}]}),
                        ),
                        Err(Fault::Unauthorized) => {
                            http_error(StatusCode::UNAUTHORIZED, "unauthorized")
                        }
                        Err(_) => reply(id, tool_result("Integration tool failed.", true)),
                    };
                }
                _ => return rpc_error(StatusCode::OK, id, -32602, "Invalid tool arguments"),
            };
            match result {
                Ok(message) => reply(id, tool_result(message, false)),
                Err(Fault::Conflict(message) | Fault::Invalid(message)) => reply(
                    id,
                    json!({
                    "isError":true,"content":[{"type":"text","text":message}]}),
                ),
                Err(Fault::Unauthorized) => http_error(StatusCode::UNAUTHORIZED, "unauthorized"),
                Err(_) => reply(id, tool_result("Execution tool failed.", true)),
            }
        }
        _ => rpc_error(StatusCode::OK, id, -32601, "Method not found"),
    }
}

fn scope(id: &str, session: bool) -> Scope<'_> {
    if session {
        Scope::Session(id)
    } else {
        Scope::Execution(id)
    }
}

async fn serve(
    state: AppState,
    grants: ProjectGrants,
    resource: String,
    headers: HeaderMap,
    body: Bytes,
    session: bool,
) -> Response {
    let Some(token) = bearer(&headers).map(str::to_owned) else {
        return http_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if uuid::Uuid::parse_str(&resource).is_err() {
        return http_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if body.len() > MAX_BODY {
        return http_error(StatusCode::PAYLOAD_TOO_LARGE, "request_too_large");
    }
    if !json_content(&headers) {
        return http_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "expected_json");
    }
    let protocol = single(&headers, "mcp-protocol-version");
    if headers.contains_key("mcp-protocol-version")
        && !protocol.is_some_and(|value| VERSIONS.contains(&value))
    {
        return http_error(StatusCode::BAD_REQUEST, "unsupported_protocol_version");
    }
    let request = decode(&body);
    let store = state.store;
    let execution = {
        let (store, resource, token, grants) = (
            store.clone(),
            resource.clone(),
            token.clone(),
            grants.clone(),
        );
        background(move || {
            store.execution_capability(scope(&resource, session), &token, &grants, now_ms())
        })
        .await
    };
    let execution = match execution {
        Ok(execution) => execution,
        Err(Fault::Unauthorized) => return http_error(StatusCode::UNAUTHORIZED, "unauthorized"),
        Err(Fault::Forbidden) => return http_error(StatusCode::FORBIDDEN, "execution_unavailable"),
        Err(Fault::Conflict(_)) => {
            if let Ok(Request {
                method,
                id: Some(id),
                ..
            }) = request
                && method == "tools/call"
            {
                return reply(
                    id,
                    tool_result("Execution can no longer be finished.", true),
                );
            }
            return http_error(StatusCode::CONFLICT, "execution_not_live");
        }
        Err(_) => return http_error(StatusCode::INTERNAL_SERVER_ERROR, "execution_unavailable"),
    };
    let request = match request {
        Ok(request) => request,
        Err(code) => {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                code,
                if code == -32700 {
                    "Parse error"
                } else {
                    "Invalid request"
                },
            );
        }
    };
    // A completed session can verify an identical completion receipt, but
    // cannot advertise tools or begin another exchange.
    if session && execution.completed && request.method != "tools/call" {
        return http_error(StatusCode::CONFLICT, "execution_not_live");
    }
    let mut params = request.params.unwrap_or_else(|| json!({}));
    let Some(id) = request.id else {
        return if request.method.starts_with("notifications/") {
            // Unsupported notifications are inert and have no JSON-RPC reply.
            limited(StatusCode::ACCEPTED.into_response())
        } else {
            rpc_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                -32600,
                "Request ID required",
            )
        };
    };
    match request.method.as_str() {
        "initialize" if initialize(&params) => {
            let requested = params["protocolVersion"].as_str().unwrap_or_default();
            if protocol.is_some_and(|version| version != requested) {
                return http_error(StatusCode::BAD_REQUEST, "inconsistent_protocol_version");
            }
            let version = if VERSIONS.contains(&requested) {
                requested
            } else {
                VERSION
            };
            reply(
                id,
                json!({
                    "protocolVersion":version,"capabilities":{"tools":{}},
                    "serverInfo":{"name":if session {"pilsner-hub-session"} else {"pilsner-hub-execution"},"version":"1.0.0"},
                }),
            )
        }
        "ping" if fields(&params, &[]) => reply(id, json!({})),
        "tools/list" if fields(&params, &[]) => {
            let mut tool = schema_definition(execution.schema);
            if session {
                let input = &mut tool["inputSchema"];
                input["properties"]["executionId"] = json!({
                    "type":"string","format":"uuid",
                    "description":"Execution ID supplied with the request prompt.",
                });
                if let Some(required) = input["required"].as_array_mut() {
                    required.push(json!("executionId"));
                } else {
                    input["required"] = json!(["executionId"]);
                }
            }
            reply(id, json!({"tools":[tool]}))
        }
        "tools/call" if fields(&params, &["name", "arguments"]) && params["name"].is_string() => {
            if params["name"] != TOOL {
                return rpc_error(StatusCode::OK, id, -32602, "Unknown tool");
            }
            let job = if session {
                let execution_id = params["arguments"]
                    .as_object_mut()
                    .and_then(|args| args.remove("executionId"));
                if !execution_id
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
                {
                    return reply(id, tool_result("A valid executionId is required.", true));
                }
                if execution_id.as_ref().and_then(Value::as_str) != Some(execution.job.as_str()) {
                    return reply(
                        id,
                        tool_result("Execution is not live in this agent session.", true),
                    );
                }
                execution.job
            } else {
                resource.clone()
            };
            let result = background(move || {
                let output = output(execution.schema.as_ref(), params.get("arguments"))
                    .map_err(|()| Fault::Invalid(String::new()))?;
                store.finish_execution(
                    scope(&resource, session),
                    &job,
                    &token,
                    output,
                    &grants,
                    now_ms(),
                )
            })
            .await;
            match result {
                Ok(()) => reply(id, tool_result("Execution finished", false)),
                Err(Fault::Unauthorized) => http_error(StatusCode::UNAUTHORIZED, "unauthorized"),
                Err(Fault::Invalid(_)) => {
                    let mut failure = tool_result("Invalid finish_execution arguments.", true);
                    failure["_meta"] = json!({"pilsnerError":"invalid_output"});
                    reply(id, failure)
                }
                Err(Fault::Conflict(_) | Fault::Forbidden) => reply(
                    id,
                    tool_result("Execution can no longer be finished.", true),
                ),
                Err(_) => reply(id, tool_result("Execution could not be finished.", true)),
            }
        }
        "initialize" | "ping" | "tools/list" | "tools/call" => {
            rpc_error(StatusCode::OK, id, -32602, "Invalid params")
        }
        "notifications/initialized" => {
            rpc_error(StatusCode::BAD_REQUEST, id, -32600, "Unexpected request ID")
        }
        _ => rpc_error(StatusCode::OK, id, -32601, "Method not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_describes_exact_finish_arguments() {
        assert_eq!(
            schema_definition(None)["inputSchema"],
            json!({
                "type":"object","properties":{},"additionalProperties":false
            })
        );
        let output = json!({"type":"object","properties":{"repo":{"type":"string"}},
            "required":["repo"],"additionalProperties":false});
        let tool = schema_definition(Some(output.clone()));
        let mut embedded = output;
        embedded["$id"] = json!(OUTPUT_ID);
        assert_eq!(
            tool,
            json!({
                "name":TOOL,"description":"Completes this execution and records the configured structured output.",
                "inputSchema":{"type":"object","required":["output"],"properties":{"output":embedded},
                    "additionalProperties":false}
            })
        );
    }

    #[test]
    fn finish_accepts_only_declared_valid_outputs() {
        let schema = json!({"type":"object","properties":{"repo":{"type":"string","enum":["paseo","hub"]}},
            "required":["repo"],"additionalProperties":false});
        assert_eq!(output(None, None), Ok(None));
        assert_eq!(output(None, Some(&json!({}))), Ok(None));
        assert!(output(None, Some(&json!({"output":{}}))).is_err());
        assert!(output(Some(&schema), None).is_err());
        for invalid in [
            json!({}),
            json!({"output":null}),
            json!({"output":{"repo":1}}),
            json!({"output":{"repo":"hub","extra":true}}),
            json!({"output":{"repo":"hub"},"extra":true}),
        ] {
            assert!(output(Some(&schema), Some(&invalid)).is_err());
        }
        assert_eq!(
            output(Some(&schema), Some(&json!({"output":{"repo":"hub"}}))),
            Ok(Some(json!({"repo":"hub"})))
        );
    }

    #[test]
    fn checks_single_bearer_and_strict_json_rpc_request() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer test"),
        );
        assert_eq!(bearer(&headers), Some("test"));
        headers.append(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer other"),
        );
        assert_eq!(bearer(&headers), None);
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer test,other"),
        );
        assert_eq!(bearer(&headers), None);
        assert!(decode(br#"{"jsonrpc":"2.0","id":"fixture","method":"tools/list"}"#).is_ok());
        for invalid in [
            br#"{"jsonrpc":"2.0","id":null,"method":"tools/list"}"#.as_slice(),
            br#"{"jsonrpc":"2.0","id":1,"id":2,"method":"tools/list"}"#,
            br#"{"jsonrpc":"2.0","method":"ping","params":[]}"#,
            br#"["2.0",1,"tools/list",{}]"#,
        ] {
            assert_eq!(decode(invalid).err(), Some(-32600));
        }
        assert_eq!(decode(b"{").err(), Some(-32700));
    }
}
