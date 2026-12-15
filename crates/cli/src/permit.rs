//! One-time permission decisions using the host's redacted, scoped RPCs.
use crate::launch_scope::{Scope, valid_id};
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use pilsner_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{self, IsTerminal, Read, Write};
use uuid::Uuid;

#[derive(Subcommand)]
pub(crate) enum Permit {
    /// List visible pending permissions.
    #[command(alias = "list")]
    Ls,
    /// Show public question text and choices for one pending request.
    Inspect { agent: String, request: Uuid },
    /// Allow one pending request, or all current requests when no ID is supplied.
    Allow {
        agent: String,
        request: Option<String>,
        #[arg(long, conflicts_with = "request")]
        all: bool,
        /// Answer a question using JSON keyed by header; use '-' to read privately from stdin.
        #[arg(long)]
        input: Option<String>,
    },
    /// Deny one pending request, or all current requests with --all.
    Deny {
        agent: String,
        request: Option<String>,
        #[arg(long, conflicts_with = "request")]
        all: bool,
        /// Attach a reason to a denial when the request supports it.
        #[arg(long)]
        message: Option<String>,
        /// Stop the requesting turn and hold queued prompts.
        #[arg(long)]
        interrupt: bool,
    },
}

#[derive(Clone, Copy)]
enum Decision {
    Allow,
    Deny,
    DenyAndInterrupt,
}

impl Decision {
    fn behavior(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny | Self::DenyAndInterrupt => "deny",
        }
    }

    fn outcome(self) -> &'static str {
        match self {
            Self::Allow => "allowed",
            Self::Deny | Self::DenyAndInterrupt => "denied",
        }
    }
}

struct Selection {
    agent: String,
    request: Option<String>,
    decision: Decision,
    input: Option<AnswerInput>,
    message: Option<String>,
}

enum AnswerInput {
    Argument(Value),
    Stdin,
}

const MAX_INPUT: usize = 32 * 1024;

fn parse_input(bytes: &[u8]) -> Result<Value> {
    ensure!(bytes.len() <= MAX_INPUT, "--input exceeds 32 KiB");
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("--input must be a JSON object"))?;
    ensure!(value.is_object(), "--input must be a JSON object");
    Ok(value)
}

impl AnswerInput {
    fn read(self) -> Result<Value> {
        match self {
            Self::Argument(value) => Ok(value),
            Self::Stdin => {
                let input = io::stdin().lock();
                ensure!(
                    !input.is_terminal(),
                    "pipe the answers into --input -; terminal input is not private"
                );
                let mut bytes = Vec::new();
                input
                    .take((MAX_INPUT + 1) as u64)
                    .read_to_end(&mut bytes)
                    .map_err(|_| anyhow::anyhow!("could not read permission answers from stdin"))?;
                parse_input(&bytes)
            }
        }
    }
}

impl Permit {
    fn selection(self) -> Result<Option<Selection>> {
        let (agent, request, all, decision, input, message) = match self {
            Self::Ls | Self::Inspect { .. } => return Ok(None),
            Self::Allow {
                agent,
                request,
                all,
                input,
            } => {
                let input = input
                    .map(|raw| {
                        ensure!(
                            request.is_some() && !all,
                            "--input requires a single request ID"
                        );
                        if raw == "-" {
                            Ok(AnswerInput::Stdin)
                        } else {
                            parse_input(raw.as_bytes()).map(AnswerInput::Argument)
                        }
                    })
                    .transpose()?;
                (agent, request, all, Decision::Allow, input, None)
            }
            Self::Deny {
                agent,
                request,
                all,
                message,
                interrupt,
            } => {
                ensure!(
                    message.as_ref().is_none_or(|s| !s.trim().is_empty()
                        && s.len() <= 8192
                        && !s
                            .chars()
                            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))),
                    "--message must be nonempty text of at most 8192 bytes"
                );
                ensure!(request.is_some() || all, "pass a request ID or --all");
                let choice = if interrupt {
                    Decision::DenyAndInterrupt
                } else {
                    Decision::Deny
                };
                (agent, request, all, choice, None, message)
            }
        };
        ensure!(!all || request.is_none(), "pass a request ID or --all");
        ensure!(valid_id(&agent, 256), "invalid agent ID or prefix");
        ensure!(
            request.as_deref().is_none_or(|id| {
                valid_id(id, 36)
                    && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                    && id.as_bytes()[0].is_ascii_hexdigit()
            }),
            "invalid permission request ID or prefix"
        );
        Ok(Some(Selection {
            agent,
            request,
            decision,
            input,
            message,
        }))
    }
}

#[derive(Deserialize)]
struct Snapshot {
    permissions: Vec<Pending>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
    agent_id: String,
    request: Request,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    id: Uuid,
    name: String,
    title: String,
    #[serde(default)]
    accepts_input: bool,
    #[serde(default)]
    accepts_message: bool,
}

impl Pending {
    fn agent_short_id(&self) -> String {
        self.agent_id.chars().take(7).collect()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListRow<'a> {
    id: Uuid,
    agent_id: &'a str,
    agent_short_id: String,
    name: &'a str,
    description: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DecisionRow<'a> {
    request_id: Uuid,
    agent_id: &'a str,
    agent_short_id: String,
    name: &'a str,
    result: &'static str,
}

fn targets<'a>(
    pending: &'a [Pending],
    agent: &str,
    request: Option<&str>,
) -> Result<Vec<&'a Pending>> {
    let mut current: Vec<_> = pending
        .iter()
        .filter(|entry| entry.agent_id == agent)
        .collect();
    current.sort_unstable_by_key(|entry| entry.request.id);
    current.dedup_by_key(|entry| entry.request.id);
    ensure!(
        !current.is_empty(),
        "no visible pending permissions for this agent"
    );
    let Some(prefix) = request else {
        return Ok(current);
    };
    if let Ok(id) = Uuid::parse_str(prefix) {
        return current
            .into_iter()
            .find(|entry| entry.request.id == id)
            .map(|entry| vec![entry])
            .context("permission request not found");
    }
    let prefix = prefix.to_ascii_lowercase();
    let mut matches = current
        .into_iter()
        .filter(|entry| entry.request.id.to_string().starts_with(&prefix));
    let only = matches.next().context("permission request not found")?;
    ensure!(
        matches.next().is_none(),
        "permission request prefix is ambiguous; use the full request ID"
    );
    Ok(vec![only])
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Question {
    header: String,
    question: String,
    choices: Vec<String>,
    multiple: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Inspection {
    agent_id: String,
    request_id: Uuid,
    questions: Vec<Question>,
}

fn safe_text(text: &str, limit: usize) -> bool {
    !text.trim().is_empty()
        && text.len() <= limit
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

async fn inspect(
    client: &mut Client,
    agent: String,
    request: Uuid,
    json_output: bool,
) -> Result<()> {
    ensure!(valid_id(&agent, 256), "invalid agent ID or prefix");
    ensure!(
        client.info["features"]["pilsnerPermissionQuestionInspect"] == true,
        "Update the host to inspect permission questions."
    );
    let scope = Scope::from_env()?;
    let result = client
        .request(
            "permission.question.inspect",
            scope.request(json!({
                "agentId":agent, "requestId":request
            })),
        )
        .await
        .map_err(|e| {
            let message = e.to_string();
            if message == "protected provider questions cannot be inspected or answered here" {
                anyhow::anyhow!("{message}")
            } else if message == "this permission request has no public questions" {
                anyhow::anyhow!("{message}")
            } else {
                anyhow::anyhow!("could not inspect a pending question in this scope")
            }
        })?;
    let reply: Inspection = serde_json::from_value(result)
        .map_err(|_| anyhow::anyhow!("invalid permission question reply"))?;
    ensure!(
        reply.request_id == request
            && valid_id(&reply.agent_id, 256)
            && reply
                .agent_id
                .to_ascii_lowercase()
                .starts_with(&agent.to_ascii_lowercase())
            && (1..=16).contains(&reply.questions.len())
            && reply.questions.iter().all(|q| safe_text(&q.header, 256)
                && safe_text(&q.question, 1024)
                && q.choices.len() <= 16
                && q.choices.iter().all(|choice| safe_text(choice, 128))),
        "invalid permission question reply"
    );
    let mut out = io::stdout().lock();
    if json_output {
        return print_json(out, &reply);
    }
    for q in &reply.questions {
        writeln!(out, "{}: {}", q.header, q.question)?;
        for choice in &q.choices {
            writeln!(out, "  - {choice}")?;
        }
        if q.multiple {
            writeln!(out, "  Multiple selections: separate choices with commas.")?;
        }
    }
    Ok(())
}

pub(crate) async fn execute(client: &mut Client, command: Permit, json_output: bool) -> Result<()> {
    if let Permit::Inspect { agent, request } = command {
        return inspect(client, agent, request, json_output).await;
    }
    let selection = command.selection()?;
    let interrupt = selection
        .as_ref()
        .is_some_and(|s| matches!(s.decision, Decision::DenyAndInterrupt));
    ensure!(
        !interrupt || client.info["features"]["pilsnerPermissionInterrupt"] == true,
        "Update the host to interrupt a turn from a permission denial."
    );
    ensure!(
        selection
            .as_ref()
            .is_none_or(|s| s.input.is_none() && s.message.is_none())
            || client.info["features"]["pilsnerPermissionOptions"] == true,
        "Update the host to edit permission answers or include a denial message."
    );
    let scope = Scope::from_env()?;
    let query = if client.info["features"]["pilsnerPermissionOptions"] == true {
        json!({"capabilities":true})
    } else {
        json!({})
    };
    let snapshot: Snapshot = serde_json::from_value(
        client
            .request("mcp.permission.list", scope.request(query))
            .await?,
    )
    .context("invalid permission snapshot from the host")?;
    let Some(selection) = selection else {
        return print_list(&snapshot.permissions, json_output);
    };

    let agent = if snapshot
        .permissions
        .iter()
        .any(|entry| entry.agent_id == selection.agent)
    {
        selection.agent.clone()
    } else {
        // Resolve against the directory: a second matching agent might have no pending request.
        let status = client
            .request("agent.status", json!({"agentId":selection.agent}))
            .await?;
        status["snapshot"]["id"]
            .as_str()
            .filter(|id| valid_id(id, 256))
            .context("invalid agent lookup response from the host")?
            .to_owned()
    };
    let pending = targets(&snapshot.permissions, &agent, selection.request.as_deref())?;
    // Check the whole selection before making any decision. An absent capability
    // is never permission to fall back to the provider's original input.
    for entry in &pending {
        if matches!(selection.decision, Decision::Allow) {
            ensure!(
                entry.request.accepts_input == selection.input.is_some(),
                if entry.request.accepts_input {
                    "This question requires --input and a single request ID"
                } else {
                    "This permission does not support --input"
                }
            );
        }
        ensure!(
            selection.message.is_none() || entry.request.accepts_message,
            "This permission does not support --message"
        );
    }
    let input = selection.input.map(AnswerInput::read).transpose()?;
    let mut accepted = Vec::new();
    for (index, entry) in pending.iter().enumerate() {
        // Interrupt on the last denial so each earlier decision gets its own
        // acknowledgement. Never send a separate, unscoped stop afterwards.
        let mut response = json!({"behavior": selection.decision.behavior()});
        if interrupt && index + 1 == pending.len() {
            response["interrupt"] = json!(true);
        }
        if let Some(input) = &input {
            response["updatedInput"] = input.clone();
        }
        if let Some(message) = &selection.message {
            response["message"] = json!(message);
        }
        let args = scope.request(json!({
            "agentId": agent,
            "requestId": entry.request.id,
            "response": response
        }));
        let confirmed = client
            .request("mcp.permission.respond", args)
            .await
            .is_ok_and(|reply| reply["success"] == true);
        if !confirmed {
            // The SDK exposes no typed distinction between host rejection and a lost reply.
            print_decisions(&accepted, json_output)?;
            bail!(
                "permission response unconfirmed for {}: {} of {} confirmed; {} not attempted. Inspect permit ls before retrying",
                entry.request.id,
                accepted.len(),
                pending.len(),
                pending.len() - accepted.len() - 1
            );
        }
        accepted.push(DecisionRow {
            request_id: entry.request.id,
            agent_id: &entry.agent_id,
            agent_short_id: entry.agent_short_id(),
            name: &entry.request.name,
            result: selection.decision.outcome(),
        });
    }
    print_decisions(&accepted, json_output)
}

fn print_list(entries: &[Pending], json_output: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if json_output {
        let rows: Vec<_> = entries
            .iter()
            .map(|entry| ListRow {
                id: entry.request.id,
                agent_id: &entry.agent_id,
                agent_short_id: entry.agent_short_id(),
                name: &entry.request.name,
                description: &entry.request.title,
            })
            .collect();
        return print_json(&mut out, &rows);
    }
    writeln!(
        out,
        "{:<12} {:<12} {:<20} DESCRIPTION",
        "AGENT", "REQ_ID", "TOOL"
    )?;
    for entry in entries {
        writeln!(
            out,
            "{:<12} {:<12} {:<20} {}",
            entry.agent_short_id(),
            &entry.request.id.to_string()[..8],
            entry.request.name,
            entry.request.title
        )?;
    }
    Ok(())
}

fn print_decisions(rows: &[DecisionRow<'_>], json_output: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if json_output {
        return print_json(&mut out, rows);
    }
    writeln!(
        out,
        "{:<12} {:<10} {:<20} RESULT",
        "REQUEST ID", "AGENT", "TOOL"
    )?;
    for row in rows {
        writeln!(
            out,
            "{:<12} {:<10} {:<20} {}",
            &row.request_id.to_string()[..8],
            row.agent_short_id,
            row.name,
            row.result
        )?;
    }
    Ok(())
}

fn print_json(mut out: impl Write, rows: &(impl Serialize + ?Sized)) -> Result<()> {
    serde_json::to_writer(&mut out, rows)?;
    writeln!(out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(agent: &str, n: u128) -> Pending {
        Pending {
            agent_id: agent.into(),
            request: Request {
                id: Uuid::from_u128(n),
                name: "command".into(),
                title: "Approve command execution".into(),
                accepts_input: false,
                accepts_message: false,
            },
        }
    }

    #[test]
    fn request_prefixes_must_be_unique_within_the_exact_agent_snapshot() -> Result<()> {
        let entries = [
            entry("agt_one", 2),
            entry("agt_two", 1),
            entry("agt_one", 1),
        ];
        assert!(targets(&entries, "agt_one", Some("0")).is_err());
        assert!(targets(&entries, "agt", None).is_err());
        let exact = Uuid::from_u128(2).to_string();
        assert_eq!(
            targets(&entries, "agt_one", Some(&exact))?[0].request.id,
            Uuid::from_u128(2)
        );
        let all = targets(&entries, "agt_one", None)?;
        assert_eq!(
            all.iter()
                .map(|item| item.request.id.as_u128())
                .collect::<Vec<_>>(),
            [1, 2]
        );
        Ok(())
    }

    #[test]
    fn explicit_blank_and_unsupported_flags_do_not_turn_into_bulk_decisions() {
        for (request, input) in [(Some("".into()), None), (None, Some("{}".into()))] {
            assert!(
                Permit::Allow {
                    agent: "agt_one".into(),
                    request,
                    all: false,
                    input
                }
                .selection()
                .is_err()
            );
        }
        for (message, interrupt, all) in [
            (Some(" ".into()), false, true),
            (None, true, false),
            (None, false, false),
        ] {
            assert!(
                Permit::Deny {
                    agent: "agt_one".into(),
                    request: None,
                    all,
                    message,
                    interrupt
                }
                .selection()
                .is_err()
            );
        }
    }
}
