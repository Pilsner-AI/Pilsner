use super::*;
use crate::{
    model::chat_tools::{Provider, snowflake},
    store::{
        Fault,
        trigger_chat_posts::{ContextualThread, Delivery as PostDelivery, Destination, Scope},
    },
};

const MAX_READ: usize = 524_288;
type ToolResult<T> = std::result::Result<T, Fault>;

fn denied() -> Fault {
    Fault::Conflict("This channel is not granted.".into())
}

fn provider_error() -> Fault {
    Fault::Conflict("The provider could not complete this request.".into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Read {
    #[serde(rename = "executionId")]
    pub execution: String,
    pub channel: String,
    pub limit: Option<u8>,
    pub thread_ts: Option<String>,
    pub cursor: Option<String>,
    pub before: Option<String>,
}

impl Read {
    pub(crate) fn validate(&self, provider: Provider) -> ToolResult<()> {
        if self.limit.is_some_and(|n| !(1..=50).contains(&n))
            || match provider {
                Provider::Slack => {
                    !provider.channel_id(&self.channel)
                        || self.before.is_some()
                        || self
                            .thread_ts
                            .as_ref()
                            .is_some_and(|ts| ReplyTarget::slack(&self.channel, ts).is_none())
                        || self.cursor.as_ref().is_some_and(|cursor| {
                            cursor.is_empty()
                                || cursor.len() > 512
                                || !cursor.bytes().all(|b| b.is_ascii_graphic())
                        })
                }
                Provider::Discord => {
                    discord_location(&self.channel).is_none()
                        || self.cursor.is_some()
                        || self.thread_ts.is_some()
                        || self.before.as_ref().is_some_and(|id| !snowflake(id))
                }
            }
        {
            return Err(Fault::Invalid(
                "Invalid channel or pagination arguments.".into(),
            ));
        }
        Ok(())
    }
}

fn discord_location(value: &str) -> Option<(&str, Option<(&str, &str)>)> {
    if snowflake(value) {
        return Some((value, None));
    }
    let location = value.strip_prefix("https://discord.com/channels/")?;
    let mut parts = location.split('/');
    let (guild, channel, message) = (parts.next()?, parts.next()?, parts.next()?);
    (parts.next().is_none() && snowflake(guild) && snowflake(channel) && snowflake(message))
        .then_some((channel, Some((guild, message))))
}

fn is_thread(kind: Option<u64>) -> bool {
    matches!(kind, Some(10..=12))
}

impl ReplyWorker {
    pub(crate) fn chat_run_link(&self, org: &str, execution: &str) -> Option<String> {
        let id = Uuid::parse_str(execution).ok()?;
        self.public_origin
            .as_ref()
            .map(|origin| format!("{origin}/#org={org}&run={id}"))
    }

    pub(crate) fn chat_connections(&self, org: &str, provider: Provider) -> Vec<String> {
        self.senders
            .iter()
            .filter(|sender| sender.org == org && sender.service == provider.service())
            .map(|sender| sender.connection.clone())
            .collect()
    }

    pub(crate) fn has_chat_sender(&self, scope: &Scope, provider: Provider) -> bool {
        self.chat_sender(scope, provider).is_ok()
    }

    fn chat_sender(&self, scope: &Scope, provider: Provider) -> ToolResult<&Sender> {
        self.senders
            .iter()
            .find(|sender| {
                sender.org == scope.org
                    && sender.connection == scope.grant.connection
                    && sender.service == provider.service()
            })
            .ok_or_else(|| Fault::Conflict("This integration connection is unavailable.".into()))
    }

    pub(crate) async fn resolve_chat_post(
        &self,
        scope: &Scope,
        provider: Provider,
        channel: &str,
        thread_ts: Option<String>,
        thread: Option<ContextualThread>,
    ) -> ToolResult<Destination> {
        let sender = self.chat_sender(scope, provider)?;
        let discord_parent = match provider {
            Provider::Slack if scope.allows(channel) => None,
            Provider::Slack => return Err(denied()),
            Provider::Discord => {
                let metadata = sender
                    .discord_channel(&self.client, channel)
                    .await
                    .map_err(|fault| {
                        if scope.allows(channel) {
                            fault
                        } else {
                            denied()
                        }
                    })?;
                let parent = discord_access(scope, channel, &metadata)?;
                if !matches!(metadata["type"].as_u64(), Some(0 | 5 | 10..=12)) {
                    return Err(Fault::Invalid(
                        "This Discord destination does not accept messages.".into(),
                    ));
                }
                if let Some(thread) = &thread {
                    if parent.is_some() || !scope.allows(channel) || !thread.valid() {
                        return Err(denied());
                    }
                    let message = sender
                        .get_chat_json(
                            &self.client,
                            sender.discord_path([
                                "channels",
                                channel,
                                "messages",
                                &thread.message,
                            ])?,
                        )
                        .await?;
                    if message["channel_id"] != channel || message["id"] != thread.message {
                        return Err(provider_error());
                    }
                }
                parent.map(str::to_owned)
            }
        };
        Ok(Destination {
            channel: channel.into(),
            slack_thread: thread_ts,
            discord_parent,
            thread,
        })
    }

    pub(crate) async fn read_chat(
        &self,
        scope: &Scope,
        provider: Provider,
        read: &Read,
    ) -> ToolResult<Value> {
        let sender = self.chat_sender(scope, provider)?;
        let limit = read.limit.unwrap_or(20);
        match provider {
            Provider::Slack => {
                if !scope.allows(&read.channel) {
                    return Err(denied());
                }
                let mut path = sender.slack_path(if read.thread_ts.is_some() {
                    "conversations.replies"
                } else {
                    "conversations.history"
                })?;
                path.query_pairs_mut()
                    .append_pair("channel", &read.channel)
                    .append_pair("limit", &limit.to_string());
                if let Some(ts) = &read.thread_ts {
                    path.query_pairs_mut().append_pair("ts", ts);
                }
                if let Some(cursor) = &read.cursor {
                    path.query_pairs_mut().append_pair("cursor", cursor);
                }
                let response = sender.get_chat_json(&self.client, path).await?;
                if response["ok"] != true {
                    return Err(provider_error());
                }
                let messages = response["messages"].as_array().ok_or_else(provider_error)?;
                Ok(json!({
                    "channel":read.channel,
                    "messages":messages.iter().take(limit as usize).map(|msg| json!({
                        "ts":msg["ts"],"thread_ts":msg["thread_ts"],"user":msg["user"],"text":msg["text"],
                    })).collect::<Vec<_>>(),
                    "nextCursor":response["response_metadata"]["next_cursor"].as_str().filter(|s| !s.is_empty())
                }))
            }
            Provider::Discord => {
                let (channel, exact) = discord_location(&read.channel).ok_or_else(denied)?;
                let metadata = sender
                    .discord_channel(&self.client, channel)
                    .await
                    .map_err(|fault| {
                        if scope.allows(channel) {
                            fault
                        } else {
                            denied()
                        }
                    })?;
                discord_access(scope, channel, &metadata)?;
                let guild = metadata["guild_id"].as_str().filter(|id| snowflake(id));
                if let Some((expected_guild, message)) = exact {
                    if guild != Some(expected_guild) || read.before.is_some() {
                        return Err(denied());
                    }
                    let path = sender.discord_path(["channels", channel, "messages", message])?;
                    let response = sender.get_chat_json(&self.client, path).await?;
                    if response["id"] != message || response["channel_id"] != channel {
                        return Err(provider_error());
                    }
                    return Ok(json!({"channel":channel,"messages":[discord_message(&response)]}));
                }
                if matches!(metadata["type"].as_u64(), Some(15 | 16)) {
                    if read.before.is_some() {
                        return Err(Fault::Invalid(
                            "Forum threads do not use message pagination.".into(),
                        ));
                    }
                    let threads = sender
                        .discord_threads(&self.client, guild, channel, limit)
                        .await?;
                    return Ok(json!({"channel":channel,"threads":threads}));
                }
                sender
                    .discord_messages(&self.client, channel, limit, read.before.as_deref())
                    .await
            }
        }
    }

    pub(crate) async fn discord_latest(&self, scope: &Scope, limit: u8) -> ToolResult<Value> {
        let sender = self.chat_sender(scope, Provider::Discord)?;
        let mut messages = Vec::new();
        let mut skipped = Vec::new();
        let mut incomplete = false;
        // Bound provider work per request even for a large allowlist.
        let scan = async {
            for channel in &scope.grant.channels {
                let Ok(metadata) = sender.discord_channel(&self.client, channel).await else {
                    skipped.push(channel);
                    continue;
                };
                if discord_access(scope, channel, &metadata).is_err() {
                    skipped.push(channel);
                    continue;
                }
                if !matches!(metadata["type"].as_u64(), Some(15 | 16)) {
                    if let Ok(page) = sender
                        .discord_messages(&self.client, channel, limit, None)
                        .await
                    {
                        append_latest(&mut messages, page);
                    } else {
                        incomplete = true;
                    }
                }
                if !is_thread(metadata["type"].as_u64())
                    && let Ok(threads) = sender
                        .discord_threads(&self.client, metadata["guild_id"].as_str(), channel, 3)
                        .await
                {
                    for thread in threads {
                        if let Some(child) = thread["id"].as_str()
                            && let Ok(page) = sender
                                .discord_messages(&self.client, child, limit, None)
                                .await
                        {
                            append_latest(&mut messages, page);
                        } else {
                            incomplete = true;
                        }
                    }
                }
            }
        };
        let timed_out = tokio::time::timeout(Duration::from_secs(12), scan)
            .await
            .is_err();
        messages.sort_by_cached_key(|msg| {
            std::cmp::Reverse(
                msg["id"]
                    .as_str()
                    .and_then(|id| id.parse::<u64>().ok())
                    .unwrap_or_default(),
            )
        });
        messages.dedup_by(|a, b| a["id"] == b["id"]);
        messages.truncate(limit as usize);
        Ok(json!({"messages":messages,"skippedChannels":skipped,
            "partial":timed_out || incomplete || !skipped.is_empty()}))
    }
}

fn append_latest(messages: &mut Vec<Value>, page: Value) {
    if let Some(items) = page["messages"].as_array() {
        messages.extend(items.iter().cloned());
    }
}

fn discord_access<'a>(
    scope: &Scope,
    channel: &str,
    metadata: &'a Value,
) -> ToolResult<Option<&'a str>> {
    if is_thread(metadata["type"].as_u64()) {
        let parent = metadata["parent_id"]
            .as_str()
            .filter(|id| *id != channel && snowflake(id) && scope.allows(id))
            .ok_or_else(denied)?;
        return Ok(Some(parent));
    }
    if scope.allows(channel) {
        Ok(None)
    } else {
        Err(denied())
    }
}

fn discord_message(msg: &Value) -> Value {
    json!({"id":msg["id"],"channel":msg["channel_id"],"author":msg["author"]["id"],
        "content":msg["content"],"timestamp":msg["timestamp"]})
}

async fn chat_json(mut response: reqwest::Response) -> ToolResult<Value> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| provider_error())? {
        if body.len() + chunk.len() > MAX_READ {
            return Err(provider_error());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| provider_error())
}

impl Sender {
    fn slack_path(&self, method: &str) -> ToolResult<Url> {
        let mut url = self.endpoint.clone();
        if url.path_segments().and_then(Iterator::last) != Some("chat.postMessage") {
            return Err(provider_error());
        }
        url.path_segments_mut()
            .map_err(|_| provider_error())?
            .pop()
            .push(method);
        Ok(url)
    }

    fn discord_path<'a>(&self, segments: impl IntoIterator<Item = &'a str>) -> ToolResult<Url> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| provider_error())?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    async fn get_chat_json(&self, client: &Client, path: Url) -> ToolResult<Value> {
        self.get_optional_chat_json(client, path)
            .await?
            .ok_or_else(provider_error)
    }

    async fn get_optional_chat_json(
        &self,
        client: &Client,
        path: Url,
    ) -> ToolResult<Option<Value>> {
        let response = client
            .get(path)
            .header(header::AUTHORIZATION, self.authorization.clone())
            .send()
            .await
            .map_err(|_| provider_error())?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(provider_error());
        }
        chat_json(response).await.map(Some)
    }

    async fn discord_channel(&self, client: &Client, channel: &str) -> ToolResult<Value> {
        let path = self.discord_path(["channels", channel])?;
        let response = self.get_chat_json(client, path).await?;
        if response["id"] != channel
            || !matches!(response["type"].as_u64(), Some(0 | 5 | 10..=12 | 15 | 16))
        {
            return Err(provider_error());
        }
        Ok(response)
    }

    async fn discord_messages(
        &self,
        client: &Client,
        channel: &str,
        limit: u8,
        before: Option<&str>,
    ) -> ToolResult<Value> {
        let mut path = self.discord_path(["channels", channel, "messages"])?;
        path.query_pairs_mut()
            .append_pair("limit", &limit.to_string());
        if let Some(before) = before {
            path.query_pairs_mut().append_pair("before", before);
        }
        let response = self.get_chat_json(client, path).await?;
        let messages = response
            .as_array()
            .ok_or_else(provider_error)?
            .iter()
            .take(limit as usize)
            .filter(|msg| msg["channel_id"] == channel && msg["id"].as_str().is_some_and(snowflake))
            .map(discord_message)
            .collect::<Vec<_>>();
        let next = (messages.len() == limit as usize).then(|| &messages[messages.len() - 1]["id"]);
        Ok(json!({"channel":channel,"messages":messages,"nextBefore":next}))
    }

    async fn discord_threads(
        &self,
        client: &Client,
        guild: Option<&str>,
        parent: &str,
        limit: u8,
    ) -> ToolResult<Vec<Value>> {
        let mut threads = BTreeSet::new();
        let mut result = Vec::new();
        for path in [
            guild
                .filter(|id| snowflake(id))
                .and_then(|id| self.discord_path(["guilds", id, "threads", "active"]).ok()),
            {
                let mut path =
                    self.discord_path(["channels", parent, "threads", "archived", "public"])?;
                path.query_pairs_mut()
                    .append_pair("limit", &limit.to_string());
                Some(path)
            },
        ]
        .into_iter()
        .flatten()
        {
            let Ok(page) = self.get_chat_json(client, path).await else {
                continue;
            };
            let Some(items) = page["threads"].as_array() else {
                continue;
            };
            for item in items
                .iter()
                .filter(|item| item["parent_id"] == parent && is_thread(item["type"].as_u64()))
            {
                if let Some(id) = item["id"].as_str().filter(|id| snowflake(id))
                    && threads.insert(id.to_string())
                {
                    result.push(json!({"id":id,"name":item["name"],"parent":parent}));
                }
                if result.len() == limit as usize {
                    return Ok(result);
                }
            }
        }
        Ok(result)
    }

    async fn ensure_message_thread(
        &self,
        client: &Client,
        parent: &str,
        thread: &ContextualThread,
    ) -> std::result::Result<(), Outcome> {
        // Discord gives a thread created from a message that message's ID.
        // After a known no-send failure, probe for that exact thread before creating it.
        let channel = self
            .discord_path(["channels", &thread.message])
            .map_err(|_| Outcome::Failed)?;
        let matches = |value: &Value| {
            value["id"] == thread.message
                && value["parent_id"] == parent
                && is_thread(value["type"].as_u64())
        };
        if let Some(existing) = self
            .get_optional_chat_json(client, channel)
            .await
            .map_err(|_| Outcome::Retry(None))?
        {
            return if matches(&existing) {
                Ok(())
            } else {
                Err(Outcome::Failed)
            };
        }
        let path = self
            .discord_path(["channels", parent, "messages", &thread.message, "threads"])
            .map_err(|_| Outcome::Failed)?;
        let response = client
            .post(path)
            .header(header::AUTHORIZATION, self.authorization.clone())
            .json(&json!({"name":thread.name}))
            .send()
            .await
            .map_err(|error| {
                if error.is_connect() {
                    Outcome::Retry(None)
                } else {
                    Outcome::Uncertain
                }
            })?;
        match response.status() {
            StatusCode::TOO_MANY_REQUESTS => Err(Outcome::rate_limited(response.headers())),
            status if status.is_success() => {
                let created = chat_json(response).await.map_err(|_| Outcome::Uncertain)?;
                if matches(&created) {
                    Ok(())
                } else {
                    Err(Outcome::Uncertain)
                }
            }
            status if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT => {
                Err(Outcome::Uncertain)
            }
            _ => Err(Outcome::Failed),
        }
    }

    pub(super) async fn send_chat_post(&self, client: &Client, job: &PostDelivery) -> Outcome {
        let channel = &job.destination.channel;
        let (url, payload) = match self.service {
            Service::Slack => {
                if !Provider::Slack.channel_id(channel) {
                    return Outcome::Failed;
                }
                let Ok(url) = self.slack_path("chat.postMessage") else {
                    return Outcome::Failed;
                };
                let mut payload = json!({"channel":channel,"text":job.body,
                    "mrkdwn":false,"unfurl_links":false,"unfurl_media":false});
                if let Some(ts) = &job.destination.slack_thread {
                    payload["thread_ts"] = json!(ts);
                }
                (url, payload)
            }
            Service::Discord => {
                let Ok(metadata) = self.discord_channel(client, channel).await else {
                    // The only request so far was a read. Retrying cannot duplicate a post.
                    return Outcome::Retry(None);
                };
                let parent = if is_thread(metadata["type"].as_u64()) {
                    let Some(parent) = metadata["parent_id"].as_str() else {
                        return Outcome::Failed;
                    };
                    Some(parent)
                } else {
                    None
                };
                if parent != job.destination.discord_parent.as_deref()
                    || !matches!(metadata["type"].as_u64(), Some(0 | 5 | 10..=12))
                {
                    return Outcome::Failed;
                }
                let channel = if let Some(thread) = &job.destination.thread {
                    if parent.is_some() || !thread.valid() {
                        return Outcome::Failed;
                    }
                    if let Err(outcome) = self.ensure_message_thread(client, channel, thread).await
                    {
                        return outcome;
                    }
                    &thread.message
                } else {
                    channel
                };
                let Ok(url) = self.discord_path(["channels", channel, "messages"]) else {
                    return Outcome::Failed;
                };
                let Ok(nonce) = Uuid::parse_str(&job.id) else {
                    return Outcome::Failed;
                };
                let nonce = nonce.simple().to_string();
                (
                    url,
                    json!({"content":job.body,"nonce":&nonce[..24],"enforce_nonce":true,
                    "allowed_mentions":{"parse":[]}}),
                )
            }
            _ => return Outcome::Failed,
        };
        // Reuse the signed-reply worker's delivery certainty and retry rules.
        self.send_request(
            client
                .post(url)
                .header(header::AUTHORIZATION, self.authorization.clone())
                .header("Idempotency-Key", &job.id)
                .json(&payload),
        )
        .await
    }
}
