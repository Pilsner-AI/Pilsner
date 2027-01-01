use crate::provider::Providers;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    future::Future,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{Mutex, Semaphore},
    time::{Instant, timeout, timeout_at},
};

const SOCKET: &str = "mobile-push-v2.sock";
const MAX_REQUEST: usize = 8192;
#[cfg(test)]
#[path = "service_test.rs"]
mod tests;
const MAX_CLIENTS: usize = 16;
const MAX_PROVIDER_SENDS: usize = 8;
use zeroize::Zeroizing;
const MAX_ENTRIES: usize = 8192;
const RETENTION: Duration = Duration::from_hours(24);
const RETRY_COOLDOWN: Duration = Duration::from_secs(2);
const DEADLINE: Duration = Duration::from_secs(9);
pub(crate) const TITLE: &str = "Pilsner";
pub(crate) const BODY: &str = "Open Pilsner to view activity.";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Accepted,
    InvalidDevice,
    InvalidCredentials,
    RateLimited,
    ProviderUnavailable,
    ProviderRejected,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request<'a> {
    version: u32,
    #[serde(borrow)]
    delivery_id: &'a str,
    attempt: u32,
    #[serde(borrow)]
    tokens: Vec<&'a str>,
    title: &'a str,
    body: &'a str,
}

pub(crate) fn valid_token(token: &str) -> bool {
    if let Some(hex) = token.strip_prefix("apns:") {
        return (64..=512).contains(&hex.len())
            && hex.len().is_multiple_of(2)
            && hex.bytes().all(lower_hex);
    }
    token.strip_prefix("fcm:").is_some_and(|part| {
        (1..=4096).contains(&part.len())
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b))
    })
}

fn lower_hex(b: u8) -> bool {
    matches!(b, b'0'..=b'9' | b'a'..=b'f')
}

fn request(raw: &[u8]) -> Option<Request<'_>> {
    let line = raw.strip_suffix(b"\n")?;
    if line.contains(&b'\n') || line.contains(&b'\r') {
        return None;
    }
    let request: Request<'_> = serde_json::from_slice(line).ok()?;
    let [token] = request.tokens.as_slice() else {
        return None;
    };
    (request.version == 2
        && request.attempt > 0
        && request
            .delivery_id
            .strip_prefix("push_")
            .is_some_and(|id| id.len() == 32 && id.bytes().all(lower_hex))
        && valid_token(token)
        && request.title == TITLE
        && request.body == BODY)
        .then_some(request)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reply<'a> {
    version: u32,
    delivery_id: &'a str,
    attempt: u32,
    outcome: Outcome,
}

#[derive(Clone, Copy)]
struct Receipt {
    last_attempt: u32,
    outcome: Outcome,
    timestamp: Instant,
}

struct Delivery {
    target: [u8; 32],
    created_at: Instant,
    receipt: Mutex<Option<Receipt>>,
}

struct Receipts {
    deliveries: Mutex<HashMap<String, Arc<Delivery>>>,
    send_slots: Semaphore,
}

impl Default for Receipts {
    fn default() -> Self {
        Self {
            deliveries: Mutex::default(),
            send_slots: Semaphore::new(MAX_PROVIDER_SENDS),
        }
    }
}

impl Delivery {
    fn expired(&self, now: Instant) -> bool {
        self.receipt.try_lock().is_ok_and(|receipt| {
            now.saturating_duration_since(receipt.map_or(self.created_at, |r| r.timestamp))
                >= RETENTION
        })
    }
}

impl Receipts {
    async fn entry(&self, id: &str, target: [u8; 32]) -> Result<Arc<Delivery>, Outcome> {
        let mut map = self.deliveries.lock().await;
        let now = Instant::now();
        if let Some(delivery) = map.get(id) {
            // A sender or waiter must keep its entry even when its retention expires.
            if Arc::strong_count(delivery) != 1 || !delivery.expired(now) {
                return if delivery.target == target {
                    Ok(delivery.clone())
                } else {
                    Err(Outcome::ProviderRejected)
                };
            }
            map.remove(id);
        }
        if map.len() >= MAX_ENTRIES {
            map.retain(|_, delivery| Arc::strong_count(delivery) != 1 || !delivery.expired(now));
            if map.len() >= MAX_ENTRIES {
                return Err(Outcome::RateLimited);
            }
        }
        let delivery = Arc::new(Delivery {
            target,
            created_at: now,
            receipt: Mutex::default(),
        });
        map.insert(id.to_owned(), delivery.clone());
        Ok(delivery)
    }
}

impl Receipt {
    fn terminal(self) -> bool {
        matches!(
            self.outcome,
            Outcome::Accepted | Outcome::InvalidDevice | Outcome::ProviderRejected
        )
    }
}

async fn deliver<F: Future<Output = Outcome>>(
    receipts: &Receipts,
    request: &Request<'_>,
    provider: impl FnOnce(Zeroizing<String>) -> F,
    deadline: Instant,
) -> Outcome {
    let token = request.tokens[0];
    let target: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    let delivery = match timeout_at(deadline, receipts.entry(request.delivery_id, target)).await {
        Ok(Ok(delivery)) => delivery,
        Ok(Err(outcome)) => return outcome,
        Err(_) => return Outcome::ProviderUnavailable,
    };
    let Ok(mut receipt) = timeout_at(deadline, delivery.receipt.lock()).await else {
        return Outcome::ProviderUnavailable;
    };
    if let Some(previous) = *receipt
        && (previous.terminal()
            || request.attempt <= previous.last_attempt
            || previous.timestamp.elapsed() < RETRY_COOLDOWN)
    {
        return previous.outcome;
    }
    let Ok(Ok(_permit)) = timeout_at(deadline, receipts.send_slots.acquire()).await else {
        return Outcome::ProviderUnavailable;
    };
    if Instant::now() >= deadline {
        return Outcome::ProviderUnavailable;
    }
    let outcome = timeout_at(deadline, provider(Zeroizing::new(token.to_owned())))
        .await
        .unwrap_or(Outcome::ProviderUnavailable);
    *receipt = Some(Receipt {
        last_attempt: request.attempt,
        outcome,
        timestamp: Instant::now(),
    });
    outcome
}

pub(crate) struct Endpoint {
    path: PathBuf,
    identity: (u64, u64),
    listener: UnixListener,
}

fn file_identity(info: &fs::Metadata) -> (u64, u64) {
    (info.dev(), info.ino())
}

impl Endpoint {
    pub(crate) fn bind(directory: &Path) -> Result<Self, &'static str> {
        let meta = directory
            .symlink_metadata()
            .map_err(|_| "identity directory is unavailable")?;
        let uid = rustix::process::geteuid().as_raw();
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return Err("identity directory must be a real owner-only directory");
        }
        let path = directory.join(SOCKET);
        let listener = UnixListener::bind(&path)
            .map_err(|_| "could not bind private socket (path may already exist)")?;
        let info = path
            .symlink_metadata()
            .map_err(|_| "could not inspect socket")?;
        let endpoint = Self {
            path,
            identity: file_identity(&info),
            listener,
        };
        if !info.file_type().is_socket() || info.uid() != uid || info.mode() & 0o077 != 0 {
            return Err("socket was not created private");
        }
        fs::set_permissions(&endpoint.path, fs::Permissions::from_mode(0o600))
            .map_err(|_| "could not restrict socket to its owner")?;
        Ok(endpoint)
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if self
            .path
            .symlink_metadata()
            .is_ok_and(|info| info.file_type().is_socket() && file_identity(&info) == self.identity)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(crate) async fn serve(endpoint: &Endpoint, providers: Providers) -> Result<(), &'static str> {
    let providers = Arc::new(providers);
    serve_with(endpoint, move |token| {
        let providers = providers.clone();
        async move { providers.send(&token).await }
    })
    .await
}

pub(crate) async fn serve_with<F>(
    endpoint: &Endpoint,
    provider: impl Fn(Zeroizing<String>) -> F + Clone + Send + 'static,
) -> Result<(), &'static str>
where
    F: Future<Output = Outcome> + Send + 'static,
{
    let receipts = Arc::new(Receipts::default());
    let capacity = Arc::new(Semaphore::new(MAX_CLIENTS));
    loop {
        let (socket, _) = endpoint
            .listener
            .accept()
            .await
            .map_err(|_| "private socket accept failed")?;
        let Ok(permit) = capacity.clone().try_acquire_owned() else {
            continue;
        };
        let (receipts, provider) = (receipts.clone(), provider.clone());
        tokio::spawn(async move {
            let _permit = permit;
            handle(socket, &receipts, provider).await;
        });
    }
}

async fn handle<F>(
    mut socket: UnixStream,
    receipts: &Receipts,
    provider: impl FnOnce(Zeroizing<String>) -> F,
) where
    F: Future<Output = Outcome>,
{
    if !socket
        .peer_cred()
        .is_ok_and(|creds| creds.uid() == rustix::process::geteuid().as_raw())
    {
        return;
    }
    let deadline = Instant::now() + DEADLINE;
    // Reserve up front so growing the buffer cannot leave old token copies behind.
    let mut buf = Zeroizing::new(Vec::with_capacity(MAX_REQUEST + 1));
    if !matches!(timeout(Duration::from_secs(2), (&mut socket).take((MAX_REQUEST + 1) as u64)
        .read_to_end(&mut buf)).await, Ok(Ok(n)) if n <= MAX_REQUEST)
    {
        return;
    }
    let Some(request) = request(&buf) else { return };
    let outcome = deliver(
        receipts,
        &request,
        provider,
        deadline - Duration::from_millis(250),
    )
    .await;
    let Ok(mut output) = serde_json::to_vec(&Reply {
        version: 2,
        delivery_id: request.delivery_id,
        attempt: request.attempt,
        outcome,
    }) else {
        return;
    };
    output.push(b'\n');
    let _ = timeout_at(deadline, async {
        socket.write_all(&output).await?;
        socket.shutdown().await
    })
    .await;
}
