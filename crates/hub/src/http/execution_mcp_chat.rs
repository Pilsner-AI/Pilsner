use super::background;
use crate::{
    model::chat_tools::{Action, Grants, Provider},
    replies::{ReplyTarget, ReplyWorker, chat_tools::Read},
    store::{
        Fault, Store, now_ms,
        trigger_chat_posts::{ContextualThread, Post},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) enum Tool {
    List(Provider),
    Read(Provider),
    Latest,
    Post(Provider),
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::List(Provider::Slack) => "slack_list_channels",
            Self::Read(Provider::Slack) => "slack_read",
            Self::Post(Provider::Slack) => "slack_post",
            Self::List(Provider::Discord) => "discord_list_channels",
            Self::Read(Provider::Discord) => "discord_read",
            Self::Post(Provider::Discord) => "discord_post",
            Self::Latest => "discord_latest",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        [
            Self::List(Provider::Slack),
            Self::Read(Provider::Slack),
            Self::Post(Provider::Slack),
            Self::List(Provider::Discord),
            Self::Read(Provider::Discord),
            Self::Post(Provider::Discord),
            Self::Latest,
        ]
        .into_iter()
        .find(|tool| tool.name() == name)
    }

    fn scope(self) -> (Provider, Action) {
        match self {
            Self::List(provider) | Self::Read(provider) => (provider, Action::Read),
            Self::Latest => (Provider::Discord, Action::Read),
            Self::Post(provider) => (provider, Action::Post),
        }
    }

    fn definition(self) -> Value {
        let mut properties = json!({"executionId":{"type":"string","format":"uuid",
            "description":"Execution ID supplied in the prompt."}});
        let mut required = vec!["executionId"];
        let description = match self {
            Self::List(_) => "List explicitly granted channel IDs.",
            Self::Read(provider) => {
                required.push("channel");
                let channel = match provider {
                    Provider::Slack => "Granted Slack channel ID.",
                    Provider::Discord => "Discord channel, forum, thread ID or exact message URL.",
                };
                properties["channel"] = json!({"type":"string","description":channel});
                properties["limit"] = json!({"type":"integer","minimum":1,"maximum":50});
                match provider {
                    Provider::Slack => {
                        properties["thread_ts"] = json!({"type":"string","description":"Optional thread starter timestamp."});
                        properties["cursor"] = json!({"type":"string","description":"nextCursor from a previous page."});
                    }
                    Provider::Discord => {
                        properties["before"] = json!({"type":"string","description":"nextBefore from a previous page."});
                    }
                }
                "Read messages from a granted destination."
            }
            Self::Latest => {
                properties["limit"] = json!({"type":"integer","minimum":1,"maximum":50});
                "Scan recent Discord messages in granted channels and their threads."
            }
            Self::Post(provider) => {
                required.extend(["channel", "content"]);
                properties["channel"] =
                    json!({"type":"string","description":"Destination channel ID."});
                properties["content"] =
                    json!({"type":"string","minLength":1,"maxLength":provider.content_limit()});
                if provider == Provider::Slack {
                    properties["thread_ts"] =
                        json!({"type":"string","description":"Optional thread starter timestamp."});
                } else {
                    properties["thread"] = json!({"type":"object","description":"Open or reuse a thread on a message in the granted channel.",
                        "required":["message","name"],"additionalProperties":false,
                        "properties":{"message":{"type":"string","description":"Message ID in the destination channel."},
                            "name":{"type":"string","minLength":1,"maxLength":100}}});
                }
                "Queue a message to a granted destination and return its durable receipt. Use the same JSON-RPC request ID to check the receipt."
            }
        };
        json!({"name":self.name(),"description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}})
    }
}

pub(super) fn definitions(grants: &Grants, link: Option<&str>) -> Vec<Value> {
    let mut tools = Vec::new();
    for (&provider, grant) in grants {
        if grant.actions.contains(&Action::Read) {
            tools.push(Tool::List(provider).definition());
            tools.push(Tool::Read(provider).definition());
            if provider == Provider::Discord {
                tools.push(Tool::Latest.definition());
            }
        }
        if grant.actions.contains(&Action::Post) {
            let mut post = Tool::Post(provider).definition();
            if let Some(link) = link {
                let description = post["description"].as_str().unwrap_or_default();
                post["description"] = json!(format!("{description} Open in Pilsner: {link}"));
            }
            tools.push(post);
        }
    }
    tools
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Latest {
    #[serde(rename = "executionId")]
    execution: String,
    limit: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PostArgs {
    #[serde(rename = "executionId")]
    execution: String,
    channel: String,
    content: String,
    thread_ts: Option<String>,
    thread: Option<ContextualThread>,
}

fn invalid() -> Fault {
    Fault::Invalid("Invalid integration tool arguments.".into())
}

pub(super) struct Call<'a> {
    pub store: Store,
    pub outbound: Option<&'a ReplyWorker>,
    pub root: String,
    pub token: String,
    pub execution: String,
    pub request_id: String,
    pub args: Value,
}

pub(super) async fn call(tool: Tool, call: Call<'_>) -> Result<Value, Fault> {
    let Call {
        store,
        outbound,
        root,
        token,
        execution,
        request_id,
        args,
    } = call;
    let (provider, action) = tool.scope();
    let authorize = || {
        let (db, root, token, execution) = (
            store.clone(),
            root.clone(),
            token.clone(),
            execution.clone(),
        );
        background(move || {
            db.trigger_chat_scope(&root, &token, &execution, provider, action, now_ms())
        })
    };
    let scope = authorize().await?;
    let outbound = outbound
        .filter(|worker| worker.has_chat_sender(&scope, provider))
        .ok_or_else(|| Fault::Conflict("This integration connection is unavailable.".into()))?;
    let result = match tool {
        Tool::List(_) if args.as_object().is_some_and(|args| args.len() == 1) => {
            json!({"connection":scope.grant.connection,"channels":scope.grant.channels})
        }
        Tool::List(_) => return Err(invalid()),
        Tool::Read(_) => {
            let read: Read = serde_json::from_value(args).map_err(|_| invalid())?;
            if read.execution != execution {
                return Err(invalid());
            }
            read.validate(provider)?;
            outbound.read_chat(&scope, provider, &read).await?
        }
        Tool::Latest => {
            let latest: Latest = serde_json::from_value(args).map_err(|_| invalid())?;
            let limit = latest.limit.unwrap_or(20);
            if latest.execution != execution || !(1..=50).contains(&limit) {
                return Err(invalid());
            }
            outbound.discord_latest(&scope, limit).await?
        }
        Tool::Post(_) => {
            let post: PostArgs = serde_json::from_value(args).map_err(|_| invalid())?;
            if post.execution != execution
                || !provider.channel_id(&post.channel)
                || post.thread_ts.as_ref().is_some_and(|ts| {
                    provider != Provider::Slack || ReplyTarget::slack(&post.channel, ts).is_none()
                })
                || post
                    .thread
                    .as_ref()
                    .is_some_and(|thread| provider != Provider::Discord || !thread.valid())
                || post.content.trim().is_empty()
                || post.content.contains('\0')
                || post.content.encode_utf16().count() > provider.content_limit()
            {
                return Err(invalid());
            }
            let prior = {
                let (db, root, token, execution, request_id, body, channel, slack_thread, thread) = (
                    store.clone(),
                    root.clone(),
                    token.clone(),
                    execution.clone(),
                    request_id.clone(),
                    post.content.clone(),
                    post.channel.clone(),
                    post.thread_ts.clone(),
                    post.thread.clone(),
                );
                let destination = crate::store::trigger_chat_posts::Destination {
                    channel,
                    slack_thread,
                    discord_parent: None,
                    thread,
                };
                background(move || {
                    db.trigger_chat_post_receipt(
                        &root,
                        &token,
                        &execution,
                        Post {
                            provider,
                            destination: &destination,
                            request_id: &request_id,
                            body: &body,
                        },
                        now_ms(),
                    )
                })
                .await?
            };
            if let Some(prior) = prior {
                return Ok(json!(prior));
            }
            let destination = outbound
                .resolve_chat_post(&scope, provider, &post.channel, post.thread_ts, post.thread)
                .await?;
            let receipt = background(move || {
                store.queue_trigger_chat_post(
                    &root,
                    &token,
                    &execution,
                    Post {
                        provider,
                        destination: &destination,
                        request_id: &request_id,
                        body: &post.content,
                    },
                    now_ms(),
                )
            })
            .await?;
            return Ok(json!(receipt));
        }
    };
    authorize().await?;
    Ok(result)
}
