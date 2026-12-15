use super::{LocalCli, Server};
use serde_json::{Value, json};
use std::{io::Write, time::Duration};

pub(super) fn definition() -> Value {
    json!({
        "name":"speak",
        "description":"Speak text to this agent's connected voice listener and wait for playback.",
        "inputSchema":{"type":"object", "required":["text"], "additionalProperties":false,
            "properties":{"text":{"type":"string","minLength":1,"maxLength":4000}}},
        "outputSchema":{"type":"object","required":["ok"],"properties":{"ok":{"type":"boolean"}}},
    })
}

impl Server {
    pub(super) async fn speak(
        &self,
        args: &Value,
        progress: &Value,
        output: &mut impl Write,
    ) -> Result<Value, &'static str> {
        let Some((cli, workspace, agent)) = self
            .speech
            .as_ref()
            .zip(self.workspace_id.as_ref())
            .zip(self.agent_id.as_ref())
            .map(|((cli, workspace), agent)| (cli, workspace, agent))
        else {
            return Err("speak requires an opted-in agent session");
        };
        let Some(text) = args["text"].as_str().map(str::trim).filter(|text| {
            args.as_object().is_some_and(|args| args.len() == 1)
                && (1..=4000).contains(&text.encode_utf16().count())
        }) else {
            return Err("speak requires only text of length 1 to 4000");
        };
        let body = json!({"agentId":agent,"workspaceId":workspace,"text":text});
        let result = request(cli, &body, progress, output).await;
        Ok(match result {
            Ok(reply) if reply["ok"] == true => {
                if self.structured {
                    json!({"content":[],"isError":false,"structuredContent":{"ok":true}})
                } else {
                    json!({"content":[{"type":"text","text":"{\"ok\":true}"}],"isError":false})
                }
            }
            _ => {
                json!({"content":[{"type":"text","text":"Voice playback could not be confirmed."}],"isError":true})
            }
        })
    }
}

async fn request(
    cli: &LocalCli,
    args: &Value,
    token: &Value,
    output: &mut impl Write,
) -> anyhow::Result<Value> {
    let key = format!("speech-{}", uuid::Uuid::new_v4().simple());
    let reply = cli.request_private("voice.speak", args, &key);
    tokio::pin!(reply);
    let mut count = 0;
    loop {
        tokio::select! {
            result=&mut reply => return result,
            _=tokio::time::sleep(Duration::from_secs(10)),if token.is_string() || token.is_number() => {
                count+=1;
                let update=json!({"jsonrpc":"2.0","method":"notifications/progress",
                    "params":{"progressToken":token,"progress":count}});
                writeln!(output,"{update}")?;
                output.flush()?;
            }
        }
    }
}
