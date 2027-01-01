use crate::service::{BODY, Outcome, TITLE};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use reqwest::{Client, Response, StatusCode};
use rustix::fs::{Mode, OFlags, open};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::Mutex, time::Instant};
use zeroize::Zeroizing;

#[cfg(test)]
#[path = "provider_test.rs"]
mod tests;

const APNS_PRODUCTION: &str = "https://api.push.apple.com/3/device/";
const APNS_SANDBOX: &str = "https://api.sandbox.push.apple.com/3/device/";
const FCM: &str = "https://fcm.googleapis.com/v1/projects/";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
const FCM_SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const MAX_SECRET: u64 = 32 * 1024;
const MAX_HTTP_BODY: usize = 32 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    apns: Option<ApnsConfig>,
    fcm: Option<FcmConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApnsConfig {
    team_id: String,
    key_id: String,
    topic: String,
    key_file: PathBuf,
    #[serde(default)]
    environment: ApnsEnvironment,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ApnsEnvironment {
    #[default]
    Production,
    Sandbox,
}

impl ApnsEnvironment {
    fn endpoint(self) -> &'static str {
        match self {
            Self::Production => APNS_PRODUCTION,
            Self::Sandbox => APNS_SANDBOX,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FcmConfig {
    project_id: String,
    client_email: String,
    key_file: PathBuf,
}

struct Apns {
    config: ApnsConfig,
    key: EncodingKey,
    bearer: Mutex<Option<Bearer>>,
}

struct Fcm {
    config: FcmConfig,
    key: EncodingKey,
    bearer: Mutex<Option<Bearer>>,
}

struct Bearer {
    value: Zeroizing<String>,
    expires: Instant,
}

pub(crate) struct Providers {
    client: Client,
    apns: Option<Apns>,
    fcm: Option<Fcm>,
}

fn private_bytes(path: &Path) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    let error = "could not read private owner-only profile or credential file";
    if !path.is_absolute() {
        return Err(error);
    }
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| error)?;
    let file = File::from(fd);
    let info = file.metadata().map_err(|_| error)?;
    if !info.is_file()
        || info.uid() != rustix::process::geteuid().as_raw()
        || info.mode() & 0o077 != 0
        || info.nlink() != 1
        || info.len() > MAX_SECRET
    {
        return Err(error);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_SECRET + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| error)?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_SECRET {
        return Err(error);
    }
    Ok(bytes)
}

impl Providers {
    pub(crate) fn load(profile: &Path) -> Result<Self, &'static str> {
        let profile: Profile = serde_json::from_slice(&private_bytes(profile)?)
            .map_err(|_| "invalid adapter profile")?;
        let apns = profile.apns.map(Apns::load).transpose()?;
        let fcm = profile.fcm.map(Fcm::load).transpose()?;
        if apns.is_none() && fcm.is_none() {
            return Err("configure at least one provider");
        }
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(7))
            .build()
            .map_err(|_| "could not create production TLS client")?;
        Ok(Self { client, apns, fcm })
    }

    pub(crate) async fn send(&self, token: &str) -> Outcome {
        if let Some(target) = token.strip_prefix("apns:")
            && let Some(apns) = &self.apns
        {
            return apns.send(&self.client, target).await;
        }
        if let Some(target) = token.strip_prefix("fcm:")
            && let Some(fcm) = &self.fcm
        {
            return fcm.send(&self.client, target).await;
        }
        Outcome::InvalidCredentials
    }
}

fn unix_seconds() -> Result<u64, Outcome> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|_| Outcome::InvalidCredentials)
}

fn clean(s: &str, max: usize, punctuation: &[u8]) -> bool {
    (1..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || punctuation.contains(&b))
}

impl Apns {
    fn load(config: ApnsConfig) -> Result<Self, &'static str> {
        let apple_id = |s: &str| {
            s.len() == 10
                && s.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        };
        if !apple_id(&config.team_id)
            || !apple_id(&config.key_id)
            || !clean(&config.topic, 255, b".-")
            || !config.topic.contains('.')
        {
            return Err("invalid APNs team ID, key ID or bundle topic");
        }
        let key = EncodingKey::from_ec_pem(&private_bytes(&config.key_file)?)
            .map_err(|_| "invalid APNs private key")?;
        Ok(Self {
            config,
            key,
            bearer: Mutex::new(None),
        })
    }

    async fn bearer(&self) -> Result<Zeroizing<String>, Outcome> {
        let mut bearer = self.bearer.lock().await;
        if let Some(existing) = bearer.as_ref().filter(|b| b.expires > Instant::now()) {
            return Ok(existing.value.clone());
        }
        #[derive(Serialize)]
        struct Claims<'a> {
            iss: &'a str,
            iat: u64,
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.config.key_id.clone());
        let value = Zeroizing::new(
            encode(
                &header,
                &Claims {
                    iss: &self.config.team_id,
                    iat: unix_seconds()?,
                },
                &self.key,
            )
            .map_err(|_| Outcome::InvalidCredentials)?,
        );
        *bearer = Some(Bearer {
            value: value.clone(),
            expires: Instant::now() + Duration::from_mins(40),
        });
        Ok(value)
    }

    async fn send(&self, client: &Client, token: &str) -> Outcome {
        self.deliver(|bearer| async move {
            let response = apns_request(
                client,
                self.config.environment,
                &self.config.topic,
                token,
                &bearer,
            )
            .send()
            .await
            .ok()?;
            Some(apns_response(response).await)
        })
        .await
    }

    async fn deliver<F: std::future::Future<Output = Option<(StatusCode, Option<Value>)>>>(
        &self,
        mut send: impl FnMut(Zeroizing<String>) -> F,
    ) -> Outcome {
        for retry in [true, false] {
            let bearer = match self.bearer().await {
                Ok(bearer) => bearer,
                Err(outcome) => return outcome,
            };
            let Some((status, value)) = send(bearer.clone()).await else {
                return Outcome::ProviderUnavailable;
            };
            if status == StatusCode::FORBIDDEN
                && value.as_ref().and_then(|v| v["reason"].as_str()) == Some("ExpiredProviderToken")
            {
                clear_bearer(&self.bearer, &bearer).await;
                if retry {
                    continue;
                }
            }
            return apns_outcome(status, value.as_ref());
        }
        Outcome::InvalidCredentials
    }
}

async fn clear_bearer(cache: &Mutex<Option<Bearer>>, rejected: &str) {
    let mut bearer = cache.lock().await;
    if bearer
        .as_ref()
        .is_some_and(|cached| cached.value.as_str() == rejected)
    {
        *bearer = None;
    }
}

impl Fcm {
    fn load(config: FcmConfig) -> Result<Self, &'static str> {
        if !clean(&config.project_id, 128, b"-")
            || !clean(&config.client_email, 256, b".@_-")
            || !config.client_email.ends_with(".iam.gserviceaccount.com")
        {
            return Err("invalid FCM project or service account address");
        }
        let key = EncodingKey::from_rsa_pem(&private_bytes(&config.key_file)?)
            .map_err(|_| "invalid FCM service account private key")?;
        Ok(Self {
            config,
            key,
            bearer: Mutex::new(None),
        })
    }

    async fn bearer(&self, client: &Client) -> Result<Zeroizing<String>, Outcome> {
        let mut bearer = self.bearer.lock().await;
        if let Some(existing) = bearer.as_ref().filter(|b| b.expires > Instant::now()) {
            return Ok(existing.value.clone());
        }
        #[derive(Serialize)]
        struct Claims<'a> {
            iss: &'a str,
            scope: &'static str,
            aud: &'static str,
            iat: u64,
            exp: u64,
        }
        let now = unix_seconds()?;
        let assertion = Zeroizing::new(
            encode(
                &Header::new(Algorithm::RS256),
                &Claims {
                    iss: &self.config.client_email,
                    scope: FCM_SCOPE,
                    aud: GOOGLE_TOKEN,
                    iat: now,
                    exp: now + 3600,
                },
                &self.key,
            )
            .map_err(|_| Outcome::InvalidCredentials)?,
        );
        let response = client
            .post(GOOGLE_TOKEN)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", &*assertion),
            ])
            .send()
            .await
            .map_err(|_| Outcome::ProviderUnavailable)?;
        let status = response.status();
        let mut value = body(response).await.ok_or(Outcome::ProviderUnavailable)?;
        if !status.is_success() {
            return Err(match value["error"].as_str() {
                Some("invalid_grant" | "invalid_client" | "unauthorized_client")
                    if status.is_client_error() =>
                {
                    Outcome::InvalidCredentials
                }
                _ => common_outcome(status),
            });
        }
        let access = value["access_token"].take();
        let lifetime = value["expires_in"]
            .as_u64()
            .filter(|n| (1..=3600).contains(n));
        let Value::String(access) = access else {
            return Err(Outcome::ProviderUnavailable);
        };
        let access = Zeroizing::new(access);
        if !clean(&access, 4096, b".-_~+/=")
            || !value["token_type"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("Bearer"))
        {
            return Err(Outcome::ProviderUnavailable);
        }
        let lifetime = lifetime.ok_or(Outcome::ProviderUnavailable)?;
        *bearer = Some(Bearer {
            value: access.clone(),
            expires: Instant::now() + Duration::from_secs(lifetime.saturating_sub(60)),
        });
        Ok(access)
    }

    async fn send(&self, client: &Client, token: &str) -> Outcome {
        let bearer = match self.bearer(client).await {
            Ok(bearer) => bearer,
            Err(outcome) => return outcome,
        };
        let response = fcm_request(client, &self.config.project_id, token, &bearer)
            .send()
            .await;
        let Ok(response) = response else {
            return Outcome::ProviderUnavailable;
        };
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            clear_bearer(&self.bearer, &bearer).await;
        }
        fcm_response(response, &self.config.project_id).await
    }
}

fn apns_request(
    client: &Client,
    environment: ApnsEnvironment,
    topic: &str,
    token: &str,
    bearer: &str,
) -> reqwest::RequestBuilder {
    client
        .post(format!("{}{token}", environment.endpoint()))
        .version(reqwest::Version::HTTP_2)
        .bearer_auth(bearer)
        .header("apns-topic", topic)
        .header("apns-push-type", "alert")
        .header("apns-priority", "10")
        .header("apns-expiration", "0")
        .json(&json!({
            "aps": { "alert": { "title": TITLE, "body": BODY } },
            "pilsnerActivity": "1",
        }))
}

fn fcm_request(
    client: &Client,
    project: &str,
    token: &str,
    bearer: &str,
) -> reqwest::RequestBuilder {
    client
        .post(format!("{FCM}{project}/messages:send"))
        .bearer_auth(bearer)
        .json(&json!({"message": {
            "token": token,
            "notification": { "title": TITLE, "body": BODY },
            "data": { "pilsnerActivity": "1" },
            "android": { "ttl": "0s" },
        }}))
}

async fn fcm_response(response: Response, project: &str) -> Outcome {
    let status = response.status();
    let value = body(response).await;
    fcm_outcome(status, value.as_ref(), project)
}

async fn apns_response(response: Response) -> (StatusCode, Option<Value>) {
    let status = response.status();
    let value = if status.is_success() {
        None
    } else {
        body(response).await
    };
    (status, value)
}

#[cfg(test)]
impl Providers {
    pub(crate) async fn send_fixture_apns(
        &self,
        client: &Client,
        address: std::net::SocketAddrV4,
        token: &str,
    ) -> Outcome {
        let Some(token) = token.strip_prefix("apns:") else {
            return Outcome::InvalidDevice;
        };
        let apns = self.apns.as_ref().expect("fixture APNs profile");
        apns.deliver(|bearer| async move {
            let request = loopback_request(
                apns_request(
                    client,
                    apns.config.environment,
                    &apns.config.topic,
                    token,
                    &bearer,
                ),
                address,
            );
            let response = client.execute(request).await.ok()?;
            Some(apns_response(response).await)
        })
        .await
    }
}

#[cfg(test)]
pub(crate) async fn send_fixture_fcm(
    client: &Client,
    address: std::net::SocketAddrV4,
    token: &str,
) -> Outcome {
    let Some(token) = token.strip_prefix("fcm:") else {
        return Outcome::InvalidDevice;
    };
    let request = loopback_request(
        fcm_request(client, "fixture", token, "fixture-only-bearer"),
        address,
    );
    match client.execute(request).await {
        Ok(response) => fcm_response(response, "fixture").await,
        Err(_) => Outcome::ProviderUnavailable,
    }
}

#[cfg(test)]
fn loopback_request(
    builder: reqwest::RequestBuilder,
    address: std::net::SocketAddrV4,
) -> reqwest::Request {
    assert!(address.ip().is_loopback());
    let mut request = builder.build().expect("build fixture request");
    // Preserve the production path, headers and JSON while routing to loopback.
    *request.url_mut() = format!("http://{address}{}", request.url().path())
        .parse()
        .expect("valid loopback URL");
    request
}

async fn body(mut response: Response) -> Option<Value> {
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len().checked_add(chunk.len())? > MAX_HTTP_BODY {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

fn common_outcome(status: StatusCode) -> Outcome {
    match status {
        StatusCode::OK => Outcome::Accepted,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Outcome::InvalidCredentials,
        StatusCode::TOO_MANY_REQUESTS => Outcome::RateLimited,
        StatusCode::REQUEST_TIMEOUT => Outcome::ProviderUnavailable,
        _ if status.is_server_error() => Outcome::ProviderUnavailable,
        _ => Outcome::ProviderRejected,
    }
}

fn apns_outcome(status: StatusCode, value: Option<&Value>) -> Outcome {
    match (status, value.and_then(|v| v["reason"].as_str())) {
        (StatusCode::GONE, Some("Unregistered")) => Outcome::InvalidDevice,
        _ => common_outcome(status),
    }
}

fn fcm_outcome(status: StatusCode, value: Option<&Value>, project: &str) -> Outcome {
    if status == StatusCode::OK {
        let valid = value.and_then(|v| v["name"].as_str()).is_some_and(|name| {
            let expected = format!("projects/{project}/messages/");
            name.strip_prefix(&expected).is_some_and(|message| {
                (1..=1024).contains(&message.len())
                    && message
                        .bytes()
                        .all(|byte| byte.is_ascii_graphic() && byte != b'/')
            })
        });
        return if valid {
            Outcome::Accepted
        } else {
            Outcome::ProviderRejected
        };
    }
    let unregistered = value
        .and_then(|v| v["error"]["details"].as_array())
        .is_some_and(|details| {
            details.iter().any(|entry| {
                entry["@type"] == "type.googleapis.com/google.firebase.fcm.v1.FcmError"
                    && entry["errorCode"] == "UNREGISTERED"
            })
        });
    if status == StatusCode::NOT_FOUND && unregistered {
        Outcome::InvalidDevice
    } else {
        common_outcome(status)
    }
}
