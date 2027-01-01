//! Operator-configured replies and workflow dispatch notifications.
use crate::{
    model::valid_slug,
    store::{Store, now_ms},
};
use anyhow::{Context, Result, ensure};
use reqwest::{Client, RequestBuilder, StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path, time::Duration};
use uuid::Uuid;

pub(crate) mod chat_tools;

pub(crate) const CLAIM_MS: i64 = 60_000;
pub(crate) const ATTEMPTS: i64 = 6;
const MAX_RESPONSE: usize = 32_768;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Service {
    GitHub,
    Slack,
    Linear,
    Discord,
    Notification,
}

impl Service {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::Slack => "slack",
            Self::Linear => "linear",
            Self::Discord => "discord",
            Self::Notification => "notification",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "service", rename_all = "snake_case")]
pub(crate) enum ReplyTarget {
    Github {
        owner: String,
        repo: String,
        number: u64,
    },
    Slack {
        channel: String,
        thread: String,
    },
    Linear {
        issue: Uuid,
        parent: Option<Uuid>,
    },
    Discord {
        thread: String,
    },
    Notification,
    WorkflowOutcome,
    WorkflowNotice,
}

fn part(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

impl ReplyTarget {
    pub(crate) fn github(repository: &str, number: u64) -> Option<Self> {
        let (owner, repo) = repository.split_once('/')?;
        (part(owner) && part(repo) && number > 0).then(|| Self::Github {
            owner: owner.into(),
            repo: repo.into(),
            number,
        })
    }

    pub(crate) fn slack(channel: &str, thread: &str) -> Option<Self> {
        let (seconds, fraction) = thread.split_once('.')?;
        (part(channel) && numeric(seconds) && fraction.len() == 6 && numeric(fraction)).then(|| {
            Self::Slack {
                channel: channel.into(),
                thread: thread.into(),
            }
        })
    }

    pub(crate) fn linear(issue: &str, parent: Option<&str>) -> Option<Self> {
        Some(Self::Linear {
            issue: issue.parse().ok()?,
            parent: match parent {
                Some(id) => Some(id.parse().ok()?),
                None => None,
            },
        })
    }

    pub(crate) fn discord(thread: &str) -> Option<Self> {
        numeric(thread).then(|| Self::Discord {
            thread: thread.into(),
        })
    }

    pub(crate) fn service(&self) -> Service {
        match self {
            Self::Github { .. } => Service::GitHub,
            Self::Slack { .. } => Service::Slack,
            Self::Linear { .. } => Service::Linear,
            Self::Discord { .. } => Service::Discord,
            Self::Notification | Self::WorkflowOutcome | Self::WorkflowNotice => {
                Service::Notification
            }
        }
    }
}

fn numeric(value: &str) -> bool {
    !value.is_empty() && value.len() <= 20 && value.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn is_completion(body: &str) -> bool {
    let Some((summary, id)) = body.split_once(". Reference: ") else {
        return false;
    };
    matches!(
        summary,
        "Pilsner run completed successfully"
            | "Pilsner run failed"
            | "Pilsner run was interrupted"
            | "Pilsner run timed out"
    ) && Uuid::parse_str(id).is_ok()
}

pub(crate) struct Delivery {
    pub run_id: String,
    pub reply_id: Option<String>,
    pub body: Option<String>,
    pub generation: String,
    pub target: ReplyTarget,
    pub status: String,
    pub attempts: i64,
    pub has_agent: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connection {
    org: String,
    connection: String,
    service: Service,
    endpoint: String,
    token_env: String,
}

struct Sender {
    org: String,
    connection: String,
    service: Service,
    endpoint: Url,
    authorization: header::HeaderValue,
}

pub struct ReplyWorker {
    client: Client,
    senders: Vec<Sender>,
    public_origin: Option<String>,
}

impl ReplyWorker {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_token_source(path, |name| std::env::var(name).ok())
    }

    pub fn open_with_token_source(
        path: &Path,
        token: impl Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let mut data = std::fs::File::open(path).context("cannot open Hub reply config")?;
        let mut bytes = Vec::new();
        use std::io::Read;
        data.by_ref().take(65_537).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 65_536, "Hub reply config exceeds 64 KiB");
        let configs = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid Hub reply config"))?;
        Self::configure(configs, token)
    }

    fn configure(
        connections: Vec<Connection>,
        token: impl Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        ensure!(
            !connections.is_empty() && connections.len() <= 64,
            "Hub reply config needs 1 to 64 connections"
        );
        let mut seen = BTreeSet::new();
        let mut senders = Vec::new();
        for c in connections {
            ensure!(
                valid_slug(&c.org) && valid_slug(&c.connection),
                "invalid reply connection scope"
            );
            ensure!(
                seen.insert((c.org.clone(), c.connection.clone(), c.service)),
                "duplicate reply connection"
            );
            let endpoint =
                Url::parse(&c.endpoint).map_err(|_| anyhow::anyhow!("invalid reply endpoint"))?;
            let loopback = endpoint.host_str().is_some_and(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
            });
            ensure!(
                endpoint.host().is_some()
                    && (endpoint.scheme() == "https" || (endpoint.scheme() == "http" && loopback))
                    && endpoint.username().is_empty()
                    && endpoint.password().is_none()
                    && endpoint.query().is_none()
                    && endpoint.fragment().is_none(),
                "reply endpoints must be HTTPS or numeric loopback HTTP without credentials, query or fragment"
            );
            ensure!(
                !c.token_env.is_empty()
                    && c.token_env.len() <= 100
                    && c.token_env
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
                "invalid reply token environment variable"
            );
            let value =
                token(&c.token_env).context("reply token environment variable is missing")?;
            ensure!(
                (1..=4096).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic()),
                "invalid reply token"
            );
            let prefix = match c.service {
                Service::Discord => "Bot ",
                Service::Linear => "",
                _ => "Bearer ",
            };
            let mut authorization = header::HeaderValue::from_str(&format!("{prefix}{value}"))
                .map_err(|_| anyhow::anyhow!("invalid reply token"))?;
            authorization.set_sensitive(true);
            senders.push(Sender {
                org: c.org,
                connection: c.connection,
                service: c.service,
                endpoint,
                authorization,
            });
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(10))
            .user_agent("pilsner-hub")
            .build()?;
        Ok(Self {
            client,
            senders,
            public_origin: None,
        })
    }

    pub fn with_public_origin(mut self, origin: Option<String>) -> Self {
        self.public_origin = origin.filter(|origin| origin.starts_with("https://"));
        self
    }

    /// Deliver at most one job from each queue for each configured service per poll.
    pub async fn tick(&self, store: &Store) -> Result<()> {
        self.tick_with_clock(store, now_ms).await
    }

    async fn tick_with_clock(
        &self,
        store: &Store,
        clock: impl Fn() -> i64 + Copy + Send + 'static,
    ) -> Result<()> {
        for sender in &self.senders {
            let db = store.clone();
            let org = sender.org.clone();
            let connection = sender.connection.clone();
            let service = sender.service;
            if let Some(job) = tokio::task::spawn_blocking(move || {
                db.claim_reply(&org, &connection, service, clock())
            })
            .await??
            {
                let allowed = if service == Service::Notification {
                    let db = store.clone();
                    let run = job.run_id.clone();
                    let generation = job.generation.clone();
                    tokio::task::spawn_blocking(move || db.can_send_notification(&run, &generation))
                        .await??
                } else {
                    true
                };
                let outcome = if allowed {
                    sender
                        .send(&self.client, &job, self.public_origin.as_deref())
                        .await
                } else {
                    Outcome::Failed
                };
                let db = store.clone();
                tokio::task::spawn_blocking(move || {
                    let (state, due) = outcome.next(job.attempts, clock());
                    db.finish_reply(&job, state, due)
                })
                .await??;
            }
            if service == Service::Notification {
                // Keep terminal outcomes progressing even when the notice queue stays full.
                for notice_queue in [false, true] {
                    let db = store.clone();
                    let org = sender.org.clone();
                    let connection = sender.connection.clone();
                    if let Some((job, allowed)) = tokio::task::spawn_blocking(move || {
                        let now = clock();
                        let job = if notice_queue {
                            db.claim_workflow_notice(&org, &connection, now)?
                        } else {
                            db.claim_workflow_outcome(&org, &connection, now)?
                        };
                        let Some(job) = job else {
                            return Ok::<_, crate::store::Fault>(None);
                        };
                        let allowed = if matches!(job.target, ReplyTarget::WorkflowNotice) {
                            db.can_send_workflow_notice(&job, clock())?
                        } else {
                            db.can_send_workflow_outcome(&job, clock())?
                        };
                        Ok(Some((job, allowed)))
                    })
                    .await??
                    {
                        let outcome = if allowed {
                            sender.send(&self.client, &job, None).await
                        } else {
                            Outcome::Failed
                        };
                        let db = store.clone();
                        tokio::task::spawn_blocking(move || {
                            let (state, due) = outcome.next(job.attempts, clock());
                            db.finish_reply(&job, state, due)
                        })
                        .await??;
                    }
                }
            }
            let db = store.clone();
            let org = sender.org.clone();
            let connection = sender.connection.clone();
            if let Some(job) = tokio::task::spawn_blocking(move || {
                db.claim_chat_post(&org, &connection, service, clock())
            })
            .await??
            {
                let outcome = sender.send_chat_post(&self.client, &job).await;
                let db = store.clone();
                tokio::task::spawn_blocking(move || {
                    let (state, due) = outcome.next(job.attempts, clock());
                    db.finish_chat_post(&job, state, due)
                })
                .await??;
            }
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Sent,
    Retry(Option<i64>),
    RetryAt(i64),
    Failed,
    Uncertain,
}

impl Outcome {
    fn rate_limited(headers: &header::HeaderMap) -> Self {
        let Some(value) = headers
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
        else {
            return Self::Retry(None);
        };
        let value = value.trim();
        if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
            let seconds = value.parse::<i64>().unwrap_or(i64::MAX);
            return Self::Retry(Some(seconds.saturating_mul(1_000)));
        }
        // Resolve an absolute HTTP date against the same clock used to commit the outbox row.
        match chrono::NaiveDateTime::parse_from_str(value, "%a, %d %b %Y %T GMT") {
            Ok(at) => Self::RetryAt(at.and_utc().timestamp_millis()),
            Err(_) => Self::Retry(None),
        }
    }

    fn next(self, attempts: i64, now: i64) -> (&'static str, i64) {
        let delay = match self {
            Self::Retry(delay) => delay.unwrap_or_default(),
            Self::RetryAt(at) => at.saturating_sub(now),
            Self::Failed => return ("failed", now),
            Self::Sent => return ("sent", now),
            Self::Uncertain => return ("uncertain", now),
        };
        if attempts >= ATTEMPTS {
            return ("failed", now);
        }
        let backoff = 1_000 * 2_i64.pow(attempts.clamp(1, ATTEMPTS) as u32);
        ("ready", now.saturating_add(delay.clamp(backoff, 300_000)))
    }
}

impl Sender {
    fn request(
        &self,
        client: &Client,
        job: &Delivery,
        origin: Option<&str>,
    ) -> Option<RequestBuilder> {
        if job.target.service() != self.service {
            return None;
        }
        let delivery_id = job.reply_id.as_deref().unwrap_or(&job.run_id);
        if matches!(
            job.target,
            ReplyTarget::Notification | ReplyTarget::WorkflowOutcome | ReplyTarget::WorkflowNotice
        ) {
            let run = Uuid::parse_str(&job.run_id).ok()?;
            let outcome = matches!(job.target, ReplyTarget::WorkflowOutcome);
            let (event, valid) = if matches!(job.target, ReplyTarget::WorkflowNotice) {
                (
                    "workflow.run.notice",
                    matches!(
                        job.status.as_str(),
                        "review_needed" | "budget_exhausted" | "evaluator_blocked"
                    ),
                )
            } else if outcome {
                (
                    "workflow.run.terminal",
                    matches!(
                        job.status.as_str(),
                        "completed" | "discarded" | "failed" | "canceled"
                    ),
                )
            } else {
                (
                    "workflow.dispatch.terminal",
                    matches!(
                        job.status.as_str(),
                        "succeeded" | "failed" | "interrupted" | "timed_out"
                    ),
                )
            };
            return (job.body.is_none() && valid).then(|| {
                client
                    .post(self.endpoint.clone())
                    .header(header::AUTHORIZATION, self.authorization.clone())
                    .header("Idempotency-Key", delivery_id)
                    .json(&json!({
                            "event": event,
                        "version": 1,
                        "run_id": run,
                        "status": job.status,
                    }))
            });
        }
        let mut message = if let Some(body) = &job.body {
            body.clone()
        } else {
            let status = match job.status.as_str() {
                "succeeded" => "completed successfully",
                "failed" => "failed",
                "interrupted" => "was interrupted",
                "timed_out" => "timed out",
                _ => return None,
            };
            format!(
                "Pilsner run {status}. Reference: {}",
                Uuid::parse_str(&job.run_id).ok()?
            )
        };
        if let Some(origin) = origin.filter(|_| job.has_agent) {
            let link = format!(
                "\n\nOpen in Pilsner: {origin}/#org={}&run={}",
                self.org,
                Uuid::parse_str(&job.run_id).ok()?
            );
            let limit = match self.service {
                Service::Discord => 2_000,
                Service::Slack => 4_000,
                _ => 65_536,
            };
            // Keep the authored reply intact if no room remains at the destination.
            if message.encode_utf16().count() + link.encode_utf16().count() <= limit {
                message.push_str(&link);
            }
        }
        let mut url = self.endpoint.clone();
        let payload = match &job.target {
            ReplyTarget::Github {
                owner,
                repo,
                number,
            } => {
                if !part(owner) || !part(repo) || *number == 0 {
                    return None;
                }
                url.path_segments_mut().ok()?.pop_if_empty().extend([
                    "repos",
                    owner,
                    repo,
                    "issues",
                    &number.to_string(),
                    "comments",
                ]);
                json!({"body":message})
            }
            ReplyTarget::Slack { channel, thread } => {
                ReplyTarget::slack(channel, thread)?;
                json!({"channel":channel,"thread_ts":thread,"text":message,"mrkdwn":false,"unfurl_links":false,"unfurl_media":false})
            }
            ReplyTarget::Linear { issue, parent } => {
                let mut input = json!({"issueId":issue,"body":message});
                if let Some(parent) = parent {
                    input["parentId"] = json!(parent);
                }
                json!({
                    "query":"mutation HubReply($input: CommentCreateInput!) { commentCreate(input: $input) { success } }",
                    "variables":{"input":input}
                })
            }
            ReplyTarget::Discord { thread } => {
                ReplyTarget::discord(thread)?;
                url.path_segments_mut()
                    .ok()?
                    .pop_if_empty()
                    .extend(["channels", thread, "messages"]);
                let nonce = Uuid::parse_str(delivery_id).ok()?.simple().to_string();
                json!({"content":message, "nonce":&nonce[..24], "enforce_nonce":true, "allowed_mentions":{"parse":[]}})
            }
            ReplyTarget::Notification
            | ReplyTarget::WorkflowOutcome
            | ReplyTarget::WorkflowNotice => return None,
        };
        Some(
            client
                .post(url)
                .header(header::AUTHORIZATION, self.authorization.clone())
                .header("Idempotency-Key", delivery_id)
                .json(&payload),
        )
    }

    async fn send(&self, client: &Client, job: &Delivery, origin: Option<&str>) -> Outcome {
        let Some(request) = self.request(client, job, origin) else {
            return Outcome::Failed;
        };
        self.send_request(request).await
    }

    async fn send_request(&self, request: RequestBuilder) -> Outcome {
        let mut response = match request.send().await {
            Ok(response) => response,
            Err(error) if error.is_connect() => return Outcome::Retry(None),
            Err(_) => return Outcome::Uncertain,
        };
        let code = response.status();
        if code == StatusCode::TOO_MANY_REQUESTS {
            return Outcome::rate_limited(response.headers());
        }
        if code.is_server_error() || code == StatusCode::REQUEST_TIMEOUT {
            return Outcome::Uncertain;
        }
        if !code.is_success() {
            return Outcome::Failed;
        }
        if matches!(
            self.service,
            Service::GitHub | Service::Discord | Service::Notification
        ) {
            return Outcome::Sent;
        }
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if body.len() + chunk.len() <= MAX_RESPONSE => {
                    body.extend_from_slice(&chunk)
                }
                Ok(None) => break,
                _ => return Outcome::Uncertain,
            }
        }
        let Ok(body) = serde_json::from_slice::<Value>(&body) else {
            return Outcome::Uncertain;
        };
        match self.service {
            Service::Slack if body["ok"] == true => Outcome::Sent,
            Service::Slack if body["error"] == "ratelimited" => {
                Outcome::rate_limited(response.headers())
            }
            Service::Slack
                if body["ok"] == false
                    && matches!(
                        body["error"].as_str(),
                        Some(
                            "invalid_auth"
                                | "missing_scope"
                                | "channel_not_found"
                                | "not_in_channel"
                                | "thread_not_found"
                        )
                    ) =>
            {
                Outcome::Failed
            }
            Service::Linear if body["data"]["commentCreate"]["success"] == true => Outcome::Sent,
            _ => Outcome::Uncertain,
        }
    }
}

#[cfg(test)]
mod tests;
