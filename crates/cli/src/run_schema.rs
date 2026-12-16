//! Bounded input and output parsing for agent run's structured-output path.
use crate::launch_scope::Scope;
use anyhow::{Context, Result, bail, ensure};
use pilsner_client::{Client, FinishStatus};
use serde_json::{Value, json};
use std::{fs::OpenOptions, io::Read, path::Path, time::Duration};

const MAX_SCHEMA_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_CANDIDATES: usize = 128;

pub(super) struct Contract {
    pub(super) schema: Value,
    validator: jsonschema::Validator,
}

impl Contract {
    pub(super) fn compile(input: &str) -> Result<Self> {
        let schema = load(input)?;
        // The validator is built without filesystem or HTTP resolvers. Bound
        // the document and reject non-local references before agent creation.
        let mut stack = vec![(&schema, 0)];
        let mut nodes = 0;
        while let Some((value, depth)) = stack.pop() {
            nodes += 1;
            ensure!(nodes <= 8192 && depth <= 32, "output schema is too complex");
            match value {
                Value::Array(items) => stack.extend(items.iter().map(|v| (v, depth + 1))),
                Value::Object(map) => {
                    for (key, value) in map {
                        if matches!(key.as_str(), "$ref" | "$dynamicRef" | "$recursiveRef")
                            && let Some(reference) = value.as_str()
                        {
                            ensure!(
                                reference.starts_with('#'),
                                "only local schema references are supported"
                            );
                        }
                        stack.push((value, depth + 1));
                    }
                }
                _ => {}
            }
        }
        let validator = jsonschema::draft7::options()
            .with_pattern_options(jsonschema::PatternOptions::regex())
            .build(&schema)
            .map_err(|_| anyhow::anyhow!("invalid or unsupported JSON schema"))?;
        Ok(Self { schema, validator })
    }

    pub(super) async fn finish(
        &self,
        client: &mut Client,
        scope: &Scope,
        id: &str,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        for attempt in 0..=2 {
            let reply = client
                .wait_for_run_output(id, timeout)
                .await
                .map_err(|_| anyhow::anyhow!("could not confirm completion of agent {id}"))?;
            match reply.status {
                FinishStatus::Timeout => bail!("timed out waiting for structured output from {id}"),
                FinishStatus::Permission => bail!("agent {id} is waiting for permission"),
                FinishStatus::Error => {
                    bail!("agent {id} failed before producing structured output")
                }
                FinishStatus::Idle => {}
            }
            ensure!(
                reply.final_agent.as_ref().is_some_and(|a| a["id"] == id),
                "could not confirm the output agent"
            );
            // The host already reconstructs the last message from the current
            // turn's timeline. Do not pull the preceding turn on an empty result.
            let text = terminal_message(reply.last_message.as_deref(), &[])
                .context("agent finished without a structured output message")?;
            if let Ok(data) = extract(text)
                && self.validator.is_valid(&data)
            {
                return Ok(data);
            }
            if attempt == 2
                || reply
                    .final_agent
                    .as_ref()
                    .is_some_and(|a| a["pilsnerEarlierTurn"] == true)
            {
                break;
            }
            let mut args = json!({
                "id":id,"activeTurnBehavior":"queue","outputSchema":self.schema,
                "prompt":"The previous response did not match the requested JSON schema. Reply with a corrected JSON value only."
            });
            if let Some(parent) = &scope.agent {
                args["sourceAgentId"] = json!(parent);
            }
            let receipt = client
                .request_keyed(
                    "agent.send.scoped",
                    scope.request(args),
                    &format!("run-output-{id}-{attempt}"),
                )
                .await
                .map_err(|_| anyhow::anyhow!("could not confirm the correction for agent {id}"))?;
            ensure!(
                receipt["agentId"] == id
                    && receipt["accepted"] == true
                    && receipt["deliveryError"].is_null(),
                "host did not accept the correction for agent {id}"
            );
        }
        bail!("agent response did not match the required output schema")
    }
}

/// Parse the schema before any agent is created. Compilation and validation are
/// the caller's responsibility; a parsed object is not proof of a valid schema.
pub(super) fn load(input: &str) -> Result<Value> {
    let input = trim(input);
    ensure!(!input.is_empty(), "--output-schema cannot be empty");
    ensure!(
        input.len() <= MAX_SCHEMA_BYTES,
        "output schema is too large"
    );
    let bytes = if input.starts_with('{') {
        input.as_bytes().to_vec()
    } else {
        read_file(Path::new(input))?
    };
    let schema: Value =
        serde_json::from_slice(&bytes).context("failed to parse output schema JSON")?;
    ensure!(schema.is_object(), "output schema must be a JSON object");
    Ok(schema)
}

fn read_file(path: &Path) -> Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .context("could not open output schema file")?;
    let metadata = file
        .metadata()
        .context("could not inspect output schema file")?;
    ensure!(metadata.is_file(), "output schema must be a regular file");
    ensure!(
        metadata.len() <= MAX_SCHEMA_BYTES as u64,
        "output schema is too large"
    );
    let mut bytes = Vec::new();
    file.take(MAX_SCHEMA_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .context("could not read output schema file")?;
    ensure!(
        bytes.len() <= MAX_SCHEMA_BYTES,
        "output schema is too large"
    );
    Ok(bytes)
}

/// Prefer the terminal message, falling back to the newest nonempty assistant
/// entry. The caller must supply only entries from the completed turn.
pub(super) fn terminal_message<'a>(
    last_message: Option<&'a str>,
    turn_entries: &'a [Value],
) -> Option<&'a str> {
    last_message
        .map(trim)
        .filter(|text| !text.is_empty())
        .or_else(|| {
            turn_entries.iter().rev().find_map(|entry| {
                let item = &entry["item"];
                if item["type"] != "assistant_message" {
                    return None;
                }
                item["text"]
                    .as_str()
                    .map(trim)
                    .filter(|text| !text.is_empty())
            })
        })
}

/// Parse the first recognized JSON candidate. Do not skip a candidate merely
/// because it would fail schema validation, and do not include output in errors.
pub(super) fn extract(response: &str) -> Result<Value> {
    ensure!(
        response.len() <= MAX_RESPONSE_BYTES,
        "structured output is too large"
    );
    if let Some(body) = fenced(response)? {
        return serde_json::from_str(trim(body))
            .map_err(|_| anyhow::anyhow!("structured output contains invalid JSON"));
    }
    let response = trim(response);
    for (count, (start, _)) in response.match_indices(['{', '[']).enumerate() {
        ensure!(
            count < MAX_CANDIDATES,
            "structured output has too many JSON candidates"
        );
        if let Some(Ok(value)) = serde_json::Deserializer::from_str(&response[start..])
            .into_iter::<Value>()
            .next()
        {
            return Ok(value);
        }
    }
    serde_json::from_str(response)
        .map_err(|_| anyhow::anyhow!("structured output contains invalid JSON"))
}

fn fenced(text: &str) -> Result<Option<&str>> {
    const FENCE: &str = "```";
    for (count, (start, _)) in text.match_indices(FENCE).enumerate() {
        ensure!(
            count < MAX_CANDIDATES,
            "structured output has too many code fences"
        );
        let tail = &text[start + FENCE.len()..];
        let tail = tail.strip_prefix("json").unwrap_or(tail);
        let Some((header, body)) = tail.split_once('\n') else {
            continue;
        };
        if trim(header).is_empty()
            && let Some((body, _)) = body.split_once("\n```")
        {
            return Ok(Some(body));
        }
    }
    Ok(None)
}

fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn accepts_inline_and_file_schemas_with_size_limits() {
        let schema = json!({"type":"object","properties":{"done":{"type":"boolean"}}});
        assert_eq!(load(&format!("  {schema}\n")).unwrap(), schema);
        let mut file = tempfile::NamedTempFile::new().unwrap();
        write!(file, "{schema}").unwrap();
        assert_eq!(load(file.path().to_str().unwrap()).unwrap(), schema);
        std::fs::write(file.path(), "[]").unwrap();
        assert!(load(file.path().to_str().unwrap()).is_err());
        std::fs::write(file.path(), vec![b' '; MAX_SCHEMA_BYTES + 1]).unwrap();
        assert!(load(file.path().to_str().unwrap()).is_err());
        assert!(load(&format!("{{{}}}", " ".repeat(MAX_SCHEMA_BYTES))).is_err());
        assert!(load("").is_err());
        assert!(load("{invalid").is_err());
    }

    #[test]
    fn prefers_terminal_text_and_ignores_non_assistant_entries() {
        let entries = [
            json!({"item":{"type":"assistant_message","text":"first"}}),
            json!({"item":{"type":"assistant_message","text":" last "}}),
            json!({"item":{"type":"user_message","text":"input"}}),
            json!({"item":{"type":"assistant_message","text":" \t "}}),
        ];
        assert_eq!(terminal_message(Some(" direct "), &entries), Some("direct"));
        assert_eq!(terminal_message(Some(" "), &entries), Some("last"));
        assert_eq!(terminal_message(None, &entries[2..]), None);
    }

    #[test]
    fn extracts_fences_then_prose_candidates_without_exposing_output() {
        assert_eq!(
            extract("prose {Bad}\n```json\n{\"ok\":true}\n```\n{}").unwrap(),
            json!({"ok":true})
        );
        assert_eq!(
            extract("answer: [1, {\"end\":\"]\"}] thanks").unwrap(),
            json!([1, {"end":"]"}])
        );
        assert_eq!(extract("true").unwrap(), json!(true));
        let error = extract("prose ```\nprivate answer\n```\n{\"ok\":true}").unwrap_err();
        assert!(!error.to_string().contains("private answer"));
        assert!(extract(&"x".repeat(MAX_RESPONSE_BYTES + 1)).is_err());
        assert!(extract(&"[x".repeat(MAX_CANDIDATES + 1)).is_err());
    }
}
