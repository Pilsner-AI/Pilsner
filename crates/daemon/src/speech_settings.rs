//! Owner-managed speech preferences and bounded OpenAI-compatible transport.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Provider {
    Local,
    Openai,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Site {
    provider: Option<Provider>,
    api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_key_origin: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    language: Option<String>,
    voice: Option<String>,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
struct Dictation {
    enabled: Option<bool>,
    stt: Site,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
struct Voice {
    enabled: Option<bool>,
    stt: Site,
    tts: Site,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Settings {
    dictation: Dictation,
    voice_mode: Voice,
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Dictation,
    VoiceIn,
    VoiceOut,
}

impl Kind {
    fn env(self) -> &'static str {
        match self {
            Self::Dictation => "PILSNER_DICTATION_STT_PROVIDER",
            Self::VoiceIn => "PILSNER_VOICE_STT_PROVIDER",
            Self::VoiceOut => "PILSNER_VOICE_TTS_PROVIDER",
        }
    }
    fn path(self) -> &'static str {
        match self {
            Self::Dictation => "dictation.stt",
            Self::VoiceIn => "voiceMode.stt",
            Self::VoiceOut => "voiceMode.tts",
        }
    }
    fn tts(self) -> bool {
        matches!(self, Self::VoiceOut)
    }
}

fn env_provider(kind: Kind) -> Option<Provider> {
    match std::env::var(kind.env()).ok()?.as_str() {
        "local" => Some(Provider::Local),
        "openai" => Some(Provider::Openai),
        _ => None,
    }
}

fn env_enabled(voice: bool) -> Option<bool> {
    match std::env::var(if voice {
        "PILSNER_VOICE_MODE_ENABLED"
    } else {
        "PILSNER_DICTATION_ENABLED"
    })
    .ok()?
    .as_str()
    {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

fn base_url(input: &str) -> Result<reqwest::Url> {
    let mut url =
        reqwest::Url::parse(input).map_err(|_| anyhow::anyhow!("invalid speech endpoint"))?;
    let loopback = url.host_str() == Some("localhost");
    ensure!(
        url.scheme() == "https"
            || url.scheme() == "http"
                && (loopback
                    || url.host_str().is_some_and(|host| host
                        .trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback()))),
        "speech endpoint must use HTTPS or loopback HTTP"
    );
    ensure!(
        url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "invalid speech endpoint"
    );
    if !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    Ok(url)
}

fn safe_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic())
}

const OPENAI_BASE: &str = "https://api.openai.com/v1/";

fn canonical_origin(url: &reqwest::Url) -> bool {
    url.scheme() == "https" && url.host_str() == Some("api.openai.com") && url.port().is_none()
}

impl Site {
    fn endpoint(&self) -> Result<reqwest::Url> {
        base_url(self.base_url.as_deref().unwrap_or(OPENAI_BASE))
    }

    fn credential<'a>(
        &'a self,
        endpoint: &reqwest::Url,
        environment: Option<&'a str>,
    ) -> Option<&'a str> {
        if let Some(key) = self.api_key.as_deref() {
            // Keep the saved credential for its original origin when the endpoint changes.
            let origin = endpoint.origin().ascii_serialization();
            return (safe_key(key)
                && self
                    .api_key_origin
                    .as_ref()
                    .is_none_or(|saved| saved == &origin))
            .then_some(key);
        }
        environment.filter(|key| canonical_origin(endpoint) && safe_key(key))
    }
}

impl Settings {
    fn site(&self, kind: Kind) -> &Site {
        match kind {
            Kind::Dictation => &self.dictation.stt,
            Kind::VoiceIn => &self.voice_mode.stt,
            Kind::VoiceOut => &self.voice_mode.tts,
        }
    }

    fn provider(&self, kind: Kind) -> Provider {
        env_provider(kind)
            .or(self.site(kind).provider)
            .unwrap_or(Provider::Local)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        for kind in [Kind::Dictation, Kind::VoiceIn, Kind::VoiceOut] {
            let site = self.site(kind);
            if let Some(url) = &site.base_url {
                ensure!(url.len() <= 4096, "speech endpoint is too long");
                base_url(url)?;
            }
            ensure!(
                site.api_key.as_deref().is_none_or(safe_key),
                "invalid speech credential"
            );
            for field in [&site.model, &site.language, &site.voice]
                .into_iter()
                .flatten()
            {
                ensure!(
                    !field.trim().is_empty()
                        && field.len() <= 256
                        && !field.chars().any(char::is_control),
                    "invalid speech setting"
                );
            }
            ensure!(
                if kind.tts() {
                    site.language.is_none()
                } else {
                    site.voice.is_none()
                },
                "unrecognized speech site field"
            );
        }
        Ok(())
    }

    pub(crate) fn patched(&self, patch: &Value) -> Result<Self> {
        let mut doc = serde_json::to_value(self)?;
        let object = patch
            .as_object()
            .filter(|o| !o.is_empty())
            .context("expected speech settings")?;
        for (section, delta) in object {
            ensure!(
                matches!(section.as_str(), "dictation" | "voiceMode"),
                "unknown speech feature"
            );
            let fields = delta
                .as_object()
                .filter(|o| !o.is_empty())
                .context("invalid speech feature")?;
            for (field, value) in fields {
                match field.as_str() {
                    "enabled" => doc[section][field] = value.clone(),
                    "stt" | "tts" if field == "stt" || section == "voiceMode" => {
                        let site = value
                            .as_object()
                            .filter(|o| !o.is_empty())
                            .context("invalid speech site")?;
                        let old = &mut doc[section][field];
                        // Give pre-binding configurations the origin of their existing endpoint.
                        if old["apiKey"].is_string() && old["apiKeyOrigin"].is_null() {
                            let origin = base_url(old["baseUrl"].as_str().unwrap_or(OPENAI_BASE))?;
                            old["apiKeyOrigin"] = json!(origin.origin().ascii_serialization());
                        }
                        if site
                            .get("provider")
                            .is_some_and(|next| *next == "local" && *next != old["provider"])
                        {
                            *old = serde_json::to_value(Site::default())?;
                        }
                        for (name, value) in site {
                            ensure!(
                                matches!(
                                    name.as_str(),
                                    "provider"
                                        | "apiKey"
                                        | "baseUrl"
                                        | "language"
                                        | "model"
                                        | "voice"
                                ),
                                "unknown speech setting"
                            );
                            old[name] = value.clone();
                        }
                        if site.contains_key("apiKey") {
                            old["apiKeyOrigin"] = if old["apiKey"].is_string() {
                                let origin =
                                    base_url(old["baseUrl"].as_str().unwrap_or(OPENAI_BASE))?;
                                json!(origin.origin().ascii_serialization())
                            } else {
                                Value::Null
                            };
                        }
                    }
                    _ => anyhow::bail!("unknown speech setting"),
                }
            }
        }
        let next: Self = serde_json::from_value(doc)?;
        next.validate()?;
        Ok(next)
    }

    pub(crate) fn view(&self, config: &config::Config) -> (Value, Value) {
        let mut overrides = json!({});
        let effective_site = |kind: Kind, overrides: &mut Value| {
            let site = self.site(kind);
            let provider = self.provider(kind);
            let path = kind.path();
            if env_provider(kind).is_some() {
                overrides[format!("features.{path}.provider")] = json!(kind.env());
            }
            let mut out = json!({"provider": provider});
            if provider == Provider::Openai {
                out["hasApiKey"] = json!(site.api_key.is_some());
                if site.api_key.is_none()
                    && site.endpoint().is_ok_and(|url| canonical_origin(&url))
                    && std::env::var("OPENAI_API_KEY").is_ok_and(|key| safe_key(&key))
                {
                    overrides[format!("features.{path}.apiKey")] = json!("OPENAI_API_KEY");
                }
                if let Some(url) = &site.base_url {
                    out["baseUrl"] = json!(url);
                }
            }
            for (key, value) in [
                ("model", &site.model),
                ("language", &site.language),
                ("voice", &site.voice),
            ] {
                if let Some(value) = value {
                    out[key] = json!(value);
                }
            }
            out
        };
        let dictation_enabled = env_enabled(false)
            .or(self.dictation.enabled)
            .unwrap_or(config.dictation.is_some())
            && config.speech_enabled;
        let voice_enabled = env_enabled(true)
            .or(self.voice_mode.enabled)
            .unwrap_or(config.voice_input)
            && config.speech_enabled;
        if env_enabled(false).is_some() {
            overrides["features.dictation.enabled"] = json!("PILSNER_DICTATION_ENABLED");
        }
        if env_enabled(true).is_some() {
            overrides["features.voiceMode.enabled"] = json!("PILSNER_VOICE_MODE_ENABLED");
        }
        let view = json!({"dictation":{"enabled":dictation_enabled,"stt":effective_site(Kind::Dictation,&mut overrides)},
                          "voiceMode":{"enabled":voice_enabled,"stt":effective_site(Kind::VoiceIn,&mut overrides),
                            "tts":effective_site(Kind::VoiceOut,&mut overrides)}});
        (view, overrides)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Backend {
    Local(crate::voice::Command),
    Openai {
        key: String,
        url: reqwest::Url,
        model: String,
        language: Option<String>,
        voice: Option<String>,
    },
}

impl config::Config {
    pub(crate) fn speech_backend(&self, kind: Kind) -> Option<Backend> {
        if !self.speech_enabled {
            return None;
        }
        let features = &self.features;
        let site = features.site(kind);
        let voice = !matches!(kind, Kind::Dictation);
        let enabled = env_enabled(voice).or(if voice {
            features.voice_mode.enabled
        } else {
            features.dictation.enabled
        });
        let local = if kind.tts() {
            self.voice.clone()
        } else {
            self.dictation.clone()
        };
        let legacy_enabled = if matches!(kind, Kind::VoiceIn) {
            self.voice_input
        } else {
            local.is_some()
        };
        match features.provider(kind) {
            Provider::Local if enabled.unwrap_or(legacy_enabled) => local.map(Backend::Local),
            Provider::Openai
                if enabled == Some(true) && site.provider == Some(Provider::Openai) =>
            {
                let url = site.endpoint().ok()?;
                let environment = std::env::var("OPENAI_API_KEY").ok();
                let key = site.credential(&url, environment.as_deref())?.to_owned();
                Some(Backend::Openai {
                    key,
                    url,
                    model: site.model.clone().unwrap_or_else(|| {
                        if kind.tts() {
                            "tts-1".into()
                        } else {
                            "whisper-1".into()
                        }
                    }),
                    language: site.language.clone(),
                    voice: site.voice.clone(),
                })
            }
            // An environment provider preference alone never redirects a local command.
            Provider::Openai if site.provider.is_none() && legacy_enabled => {
                local.map(Backend::Local)
            }
            _ => None,
        }
    }
}

pub(crate) fn request_client() -> Result<reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(40))
        .build()
        .map_err(|_| anyhow::anyhow!("could not configure speech transport"))?;
    let _ = CLIENT.set(client.clone());
    Ok(client)
}

pub(crate) async fn collect(response: reqwest::Response, max: usize) -> Result<Vec<u8>> {
    let mut response = response
        .error_for_status()
        .map_err(|_| anyhow::anyhow!("speech endpoint rejected the request"))?;
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= max as u64),
        "speech response is too large"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("speech response could not be read"))?
    {
        ensure!(
            bytes.len() + chunk.len() <= max,
            "speech response is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Bytes, http::HeaderMap, routing::post};

    #[test]
    fn credentials_do_not_follow_an_endpoint_to_another_origin() -> Result<()> {
        let settings = Settings::default();
        let site = settings.site(Kind::VoiceOut);
        let canonical = site.endpoint()?;
        assert_eq!(
            site.credential(&canonical, Some("env-fixture")),
            Some("env-fixture")
        );
        for other in [
            "https://api.openai.com:8443/v1",
            "https://api.openai.com.example.test/v1",
            "http://127.0.0.1:8082/v1",
        ] {
            assert_eq!(
                site.credential(&base_url(other)?, Some("env-fixture")),
                None
            );
        }
        let first = settings.patched(&json!({"voiceMode":{"tts":{
            "provider":"openai","apiKey":"saved-fixture","baseUrl":"http://127.0.0.1:8082/v1"
        }}}))?;
        let moved =
            first.patched(&json!({"voiceMode":{"tts":{"baseUrl":"http://127.0.0.1:8083/v1"}}}))?;
        let moved_site = moved.site(Kind::VoiceOut);
        assert_eq!(moved_site.credential(&moved_site.endpoint()?, None), None);
        assert_eq!(moved_site.api_key.as_deref(), Some("saved-fixture"));
        let rebound =
            moved.patched(&json!({"voiceMode":{"tts":{"apiKey":"reentered-fixture"}}}))?;
        let site = rebound.site(Kind::VoiceOut);
        assert_eq!(
            site.credential(&site.endpoint()?, None),
            Some("reentered-fixture")
        );
        let cleared = rebound.patched(&json!({"voiceMode":{"tts":{"baseUrl":null}}}))?;
        let site = cleared.site(Kind::VoiceOut);
        assert_eq!(
            site.credential(&site.endpoint()?, Some("env-fixture")),
            None
        );
        assert_eq!(site.api_key.as_deref(), Some("reentered-fixture"));
        Ok(())
    }

    #[tokio::test]
    async fn configured_speech_uses_only_the_selected_loopback_backend() -> Result<()> {
        const KEY: &str = "isolated-speech-fixture-key";
        const WAV: &[u8] = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x22\x56\0\0\x44\xac\0\0\x02\0\x10\0data\x04\0\0\0\x00\x80\xff\x7f";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/v1", listener.local_addr()?);
        let app = Router::new()
            .route("/v1/audio/transcriptions", post(|headers: HeaderMap, body: Bytes| async move {
                assert_eq!(headers["authorization"], format!("Bearer {KEY}"));
                assert!(headers["content-type"].to_str().unwrap().starts_with("multipart/form-data"));
                assert!(body.windows(4).any(|part| part == b"RIFF"));
                assert!(body.windows(11).any(|part| part == b"fixture-stt"));
                axum::Json(json!({"text":"fixture transcript"}))
            }))
            .route("/v1/audio/speech", post(|headers: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(headers["authorization"], format!("Bearer {KEY}"));
                assert_eq!(body, json!({"model":"fixture-tts","voice":"sage","input":"fixture text","response_format":"wav"}));
                WAV
            }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let mut config = config::Config::default();
        assert!(config.speech_backend(Kind::Dictation).is_none());
        config.features = config.features.patched(&json!({
            "dictation":{"enabled":true,"stt":{"provider":"openai","baseUrl":url,"apiKey":KEY,"model":"fixture-stt"}},
            "voiceMode":{"enabled":true,"tts":{"provider":"openai","baseUrl":url,"apiKey":KEY,"model":"fixture-tts","voice":"sage"}}
        }))?;
        let (view, overrides) = config.features.view(&config);
        assert_eq!(view["dictation"]["stt"]["hasApiKey"], true);
        assert!(!view.to_string().contains(KEY));
        assert!(!overrides.to_string().contains(KEY));
        let input = config
            .speech_backend(Kind::Dictation)
            .context("dictation backend")?;
        let output = config
            .speech_backend(Kind::VoiceOut)
            .context("voice backend")?;
        assert_eq!(
            crate::dictation::recognize(&input, 16000, vec![0; 128]).await?,
            "fixture transcript"
        );
        assert_eq!(
            crate::voice::synthesize_backend(&output, "fixture text").await?,
            WAV
        );
        config.features = config
            .features
            .patched(&json!({"dictation":{"enabled":false}}))?;
        assert!(config.speech_backend(Kind::Dictation).is_none());
        assert!(
            config
                .features
                .patched(&json!({"voiceMode":{"tts":{"baseUrl":"http://192.0.2.1/v1"}}}))
                .is_err()
        );
        server.abort();
        Ok(())
    }
}
