//! Owner-managed speech preferences and bounded OpenAI-compatible transport.
use super::*;
use serde::{Deserialize, Serialize};
use std::path::Path;

mod local;
pub(crate) use local::LocalCommand;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    speaker_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speed: Option<serde_json::Number>,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
struct Dictation {
    enabled: Option<bool>,
    stt: Site,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
struct VoiceLlm {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

impl VoiceLlm {
    fn is_empty(&self) -> bool {
        self.provider.is_none() && self.model.is_none()
    }
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
struct Voice {
    enabled: Option<bool>,
    stt: Site,
    tts: Site,
    #[serde(skip_serializing_if = "VoiceLlm::is_empty")]
    llm: VoiceLlm,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Settings {
    dictation: Dictation,
    voice_mode: Voice,
    // Disk-only so owner settings and patches cannot reveal or replace a host path.
    #[serde(skip_serializing_if = "Option::is_none")]
    local_models_dir: Option<PathBuf>,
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
    fn local_model_env(self) -> &'static str {
        match self {
            Self::Dictation => "PILSNER_DICTATION_LOCAL_STT_MODEL",
            Self::VoiceIn => "PILSNER_VOICE_LOCAL_STT_MODEL",
            Self::VoiceOut => "PILSNER_VOICE_LOCAL_TTS_MODEL",
        }
    }

    fn model_env(self, provider: Provider) -> &'static str {
        match provider {
            Provider::Local => self.local_model_env(),
            Provider::Openai if self.tts() => "PILSNER_TTS_MODEL",
            Provider::Openai => "PILSNER_STT_MODEL",
        }
    }

    fn key_env(self) -> [&'static str; 2] {
        [
            if self.tts() {
                "OPENAI_TTS_API_KEY"
            } else {
                "OPENAI_STT_API_KEY"
            },
            "OPENAI_API_KEY",
        ]
    }

    fn url_env(self) -> [&'static str; 2] {
        [
            if self.tts() {
                "OPENAI_TTS_BASE_URL"
            } else {
                "OPENAI_STT_BASE_URL"
            },
            "OPENAI_BASE_URL",
        ]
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

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn bounded(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}

fn env_text(env: &impl Fn(&str) -> Option<String>, name: &str, max: usize) -> Option<String> {
    env(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| bounded(value, max))
}

fn env_provider(env: &impl Fn(&str) -> Option<String>, kind: Kind) -> Option<Provider> {
    match env_text(env, kind.env(), 16)?.as_str() {
        "local" => Some(Provider::Local),
        "openai" => Some(Provider::Openai),
        _ => None,
    }
}

fn enabled_env(voice: bool) -> &'static str {
    if voice {
        "PILSNER_VOICE_MODE_ENABLED"
    } else {
        "PILSNER_DICTATION_ENABLED"
    }
}

fn env_enabled(env: &impl Fn(&str) -> Option<String>, voice: bool) -> Option<bool> {
    match env_text(env, enabled_env(voice), 8)?.as_str() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

fn speaker_env(env: &impl Fn(&str) -> Option<String>) -> Option<u32> {
    env_text(env, "PILSNER_VOICE_LOCAL_TTS_SPEAKER_ID", 10)?
        .parse()
        .ok()
}

fn valid_speed(number: &serde_json::Number) -> bool {
    number
        .as_f64()
        .is_some_and(|value| (0.25..=4.0).contains(&value))
}

fn speed_env(env: &impl Fn(&str) -> Option<String>) -> Option<serde_json::Number> {
    env_text(env, "PILSNER_VOICE_LOCAL_TTS_SPEED", 24)?
        .parse::<serde_json::Number>()
        .ok()
        .filter(valid_speed)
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

    fn runtime_endpoint(
        &self,
        env: &impl Fn(&str) -> Option<String>,
        kind: Kind,
    ) -> Result<(reqwest::Url, Option<&'static str>)> {
        // A legacy saved key without origin data is tied to its saved/default URL.
        if self.base_url.is_none() && self.api_key.is_none() {
            for name in kind.url_env() {
                if let Some(url) = env_text(env, name, 4096).and_then(|value| base_url(&value).ok())
                {
                    return Ok((url, Some(name)));
                }
            }
        }
        Ok((self.endpoint()?, None))
    }

    fn environment_key(
        &self,
        env: &impl Fn(&str) -> Option<String>,
        kind: Kind,
        url: &reqwest::Url,
    ) -> Option<(String, &'static str)> {
        if self.api_key.is_some() || !canonical_origin(url) {
            return None;
        }
        kind.key_env().into_iter().find_map(|name| {
            env_text(env, name, 4096)
                .filter(|value| safe_key(value))
                .map(|value| (value, name))
        })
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

    fn provider(&self, env: &impl Fn(&str) -> Option<String>, kind: Kind) -> Provider {
        env_provider(env, kind)
            .or(self.site(kind).provider)
            .unwrap_or(Provider::Local)
    }

    fn language(
        &self,
        env: &impl Fn(&str) -> Option<String>,
        kind: Kind,
    ) -> (Option<String>, Option<&'static str>) {
        let names: &[&str] = match kind {
            Kind::Dictation => &["PILSNER_DICTATION_LANGUAGE"],
            Kind::VoiceIn => &["PILSNER_VOICE_LANGUAGE", "PILSNER_DICTATION_LANGUAGE"],
            Kind::VoiceOut => &[],
        };
        for &name in names {
            if let Some(value) = env_text(env, name, 256) {
                return (Some(value), Some(name));
            }
        }
        (
            self.site(kind).language.clone().or_else(|| {
                matches!(kind, Kind::VoiceIn)
                    .then(|| self.dictation.stt.language.clone())
                    .flatten()
            }),
            None,
        )
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let llm = &self.voice_mode.llm;
        ensure!(
            llm.provider.as_deref().is_none_or(|s| bounded(s, 128))
                && llm.model.as_deref().is_none_or(|s| bounded(s, 256)),
            "invalid voice language model preference"
        );
        ensure!(
            self.local_models_dir
                .as_deref()
                .is_none_or(local::valid_root),
            "invalid local speech model directory"
        );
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
                        && site.speed.as_ref().is_none_or(valid_speed)
                        && (site.provider != Some(Provider::Openai)
                            || (site.speaker_id.is_none() && site.speed.is_none()))
                } else {
                    site.voice.is_none() && site.speaker_id.is_none() && site.speed.is_none()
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
                    "llm" if section == "voiceMode" => {
                        let fields = value
                            .as_object()
                            .filter(|o| !o.is_empty())
                            .context("invalid voice language model settings")?;
                        for (name, value) in fields {
                            ensure!(
                                matches!(name.as_str(), "provider" | "model"),
                                "unknown voice language model setting"
                            );
                            doc[section][field][name] = value.clone();
                        }
                    }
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
                        if site
                            .get("provider")
                            .is_some_and(|next| *next == "openai" && *next != old["provider"])
                        {
                            // Local synth options have no meaning on the cloud backend.
                            for field in ["speakerId", "speed", "voice"] {
                                old[field] = Value::Null;
                            }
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
                                        | "speakerId"
                                        | "speed"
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
        self.view_with(config, &process_env)
    }

    fn view_with(
        &self,
        config: &config::Config,
        env: &impl Fn(&str) -> Option<String>,
    ) -> (Value, Value) {
        let mut overrides = json!({});
        let effective_site = |kind: Kind, overrides: &mut Value| {
            let site = self.site(kind);
            let provider = self.provider(env, kind);
            let path = kind.path();
            if env_provider(env, kind).is_some() {
                overrides[format!("features.{path}.provider")] = json!(kind.env());
            }
            let mut out = json!({"provider": provider});
            let mut note = |field: &str, name: &str| {
                overrides[format!("features.{path}.{field}")] = json!(name);
            };
            if let Some(language) = self.language(env, kind).1 {
                note("language", language);
            }
            let model_name = kind.model_env(provider);
            if env_text(env, model_name, 256).is_some() {
                note("model", model_name);
            }
            if provider == Provider::Openai {
                out["hasApiKey"] = json!(site.api_key.is_some());
                if let Ok((url, source)) = site.runtime_endpoint(env, kind) {
                    if let Some(name) = source {
                        note("baseUrl", name);
                    }
                    if let Some((_, name)) = site.environment_key(env, kind, &url) {
                        note("apiKey", name);
                    }
                }
                if let Some(url) = &site.base_url {
                    out["baseUrl"] = json!(url);
                }
            }
            if kind.tts() {
                let name = if provider == Provider::Local {
                    "PILSNER_VOICE_LOCAL_TTS_VOICE"
                } else {
                    "PILSNER_TTS_VOICE"
                };
                if env_text(env, name, 256).is_some() {
                    note("voice", name);
                }
                if provider == Provider::Local {
                    if speaker_env(env).is_some() {
                        note("speakerId", "PILSNER_VOICE_LOCAL_TTS_SPEAKER_ID");
                    }
                    if speed_env(env).is_some() {
                        note("speed", "PILSNER_VOICE_LOCAL_TTS_SPEED");
                    }
                    if let Some(value) = site.speaker_id {
                        out["speakerId"] = json!(value);
                    }
                    if let Some(value) = &site.speed {
                        out["speed"] = json!(value);
                    }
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
        let dictation_enabled = env_enabled(env, false)
            .or(self.dictation.enabled)
            .unwrap_or(config.dictation.is_some())
            && config.speech_enabled;
        let voice_enabled = env_enabled(env, true)
            .or(self.voice_mode.enabled)
            .unwrap_or(config.voice_input)
            && config.speech_enabled;
        if env_enabled(env, false).is_some() {
            overrides["features.dictation.enabled"] = json!("PILSNER_DICTATION_ENABLED");
        }
        if env_enabled(env, true).is_some() {
            overrides["features.voiceMode.enabled"] = json!("PILSNER_VOICE_MODE_ENABLED");
        }
        if env_text(env, "PILSNER_LOCAL_MODELS_DIR", 4096)
            .is_some_and(|value| local::valid_root(Path::new(&value)))
        {
            overrides["features.localModelsDir"] = json!("PILSNER_LOCAL_MODELS_DIR");
        }
        let mut view = json!({"dictation":{"enabled":dictation_enabled,"stt":effective_site(Kind::Dictation,&mut overrides)},
                          "voiceMode":{"enabled":voice_enabled,"stt":effective_site(Kind::VoiceIn,&mut overrides),
                            "tts":effective_site(Kind::VoiceOut,&mut overrides)}});
        // A preference never changes the agent bound to an active voice session.
        let mut llm = self.voice_mode.llm.clone();
        if let Some(provider) = env_text(env, "PILSNER_VOICE_LLM_PROVIDER", 128) {
            overrides["features.voiceMode.llm.provider"] = json!("PILSNER_VOICE_LLM_PROVIDER");
            llm.provider = Some(provider.to_ascii_lowercase());
        }
        if !llm.is_empty() {
            view["voiceMode"]["llm"] = json!(llm);
        }
        (view, overrides)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Backend {
    Local(LocalCommand),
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
        self.speech_backend_with(kind, &process_env)
    }

    fn speech_backend_with(
        &self,
        kind: Kind,
        env: &impl Fn(&str) -> Option<String>,
    ) -> Option<Backend> {
        if !self.speech_enabled {
            return None;
        }
        let features = &self.features;
        let site = features.site(kind);
        let voice = !matches!(kind, Kind::Dictation);
        let enabled = env_enabled(env, voice).or(if voice {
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
        let language = features.language(env, kind).0;
        let local_backend = || {
            LocalCommand::new(
                local?,
                features
                    .local_models_dir
                    .as_deref()
                    .or(self.default_speech_models_dir.as_deref()),
                kind,
                site,
                language.clone(),
                env,
            )
            .map(Backend::Local)
        };
        match features.provider(env, kind) {
            Provider::Local if enabled.unwrap_or(legacy_enabled) => local_backend(),
            Provider::Openai
                if enabled == Some(true) && site.provider == Some(Provider::Openai) =>
            {
                let (url, _) = site.runtime_endpoint(env, kind).ok()?;
                let environment = site.environment_key(env, kind, &url).map(|(key, _)| key);
                let key = site.credential(&url, environment.as_deref())?.to_owned();
                Some(Backend::Openai {
                    key,
                    url,
                    model: env_text(env, kind.model_env(Provider::Openai), 256)
                        .or_else(|| site.model.clone())
                        .unwrap_or_else(|| {
                            if kind.tts() {
                                "tts-1".into()
                            } else {
                                "whisper-1".into()
                            }
                        }),
                    language,
                    voice: if kind.tts() {
                        env_text(env, "PILSNER_TTS_VOICE", 256).or_else(|| site.voice.clone())
                    } else {
                        None
                    },
                })
            }
            // An environment provider preference alone never redirects a local command.
            Provider::Openai if site.provider.is_none() && enabled.unwrap_or(legacy_enabled) => {
                local_backend()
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
    fn speech_provider_overrides_are_independent_and_never_rewrite_saved_preferences() -> Result<()>
    {
        let saved = Settings::default().patched(&json!({
            "dictation":{"stt":{"provider":"local"}},
            "voiceMode":{"stt":{"provider":"openai"},"tts":{"provider":"local"},
                "llm":{"provider":"codex","model":"saved-model"}}
        }))?;
        let config = config::Config::default();
        let overrides = |key: &str| match key {
            "PILSNER_DICTATION_STT_PROVIDER" | "PILSNER_VOICE_TTS_PROVIDER" => {
                Some("openai".into())
            }
            "PILSNER_VOICE_STT_PROVIDER" => Some(" local ".into()),
            "PILSNER_VOICE_LLM_PROVIDER" => Some(" Claude ".into()),
            _ => None,
        };
        let (effective, sources) = saved.view_with(&config, &overrides);
        assert_eq!(effective["dictation"]["stt"]["provider"], "openai");
        assert_eq!(effective["voiceMode"]["stt"]["provider"], "local");
        assert_eq!(effective["voiceMode"]["tts"]["provider"], "openai");
        assert_eq!(
            effective["voiceMode"]["llm"],
            json!({"provider":"claude","model":"saved-model"})
        );
        assert_eq!(
            sources,
            json!({
                "features.dictation.stt.provider":"PILSNER_DICTATION_STT_PROVIDER",
                "features.voiceMode.stt.provider":"PILSNER_VOICE_STT_PROVIDER",
                "features.voiceMode.tts.provider":"PILSNER_VOICE_TTS_PROVIDER",
                "features.voiceMode.llm.provider":"PILSNER_VOICE_LLM_PROVIDER"
            })
        );
        let (fallback, sources) = saved.view_with(&config, &|key| match key {
            "PASEO_VOICE_LLM_PROVIDER" => Some("claude".into()),
            "PILSNER_VOICE_LLM_PROVIDER" => Some("  ".into()),
            _ => Some("invalid speech backend".into()),
        });
        assert_eq!(fallback["voiceMode"]["llm"]["provider"], "codex");
        assert_eq!(fallback["voiceMode"]["stt"]["provider"], "openai");
        assert_eq!(fallback["voiceMode"]["tts"]["provider"], "local");
        assert_eq!(fallback["dictation"]["stt"]["provider"], "local");
        assert!(sources.get("features.voiceMode.llm.provider").is_none());
        let cleared = saved.patched(&json!({"voiceMode":{"llm":{"provider":null}}}))?;
        let (view, _) = cleared.view_with(&config, &|_| None);
        assert_eq!(view["voiceMode"]["llm"], json!({"model":"saved-model"}));
        let cleared = cleared.patched(&json!({"voiceMode":{"llm":{"model":null}}}))?;
        assert!(
            serde_json::to_value(cleared)?["voiceMode"]
                .get("llm")
                .is_none()
        );
        for invalid in [
            json!({"apiKey":"private"}),
            json!({"provider":" "}),
            json!({"model":42}),
            json!({"provider":"x".repeat(129)}),
        ] {
            assert!(
                saved
                    .patched(&json!({"voiceMode":{"llm":invalid}}))
                    .is_err()
            );
        }
        Ok(())
    }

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

    #[cfg(unix)]
    #[tokio::test]
    async fn advanced_speech_settings_reach_real_local_processes_without_leaking() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let home = fixture.path().join("isolated-home");
        crate::init_home(&home)?;
        let saved_root = fixture.path().join("saved root");
        let environment_root = fixture.path().join("private environment root");
        let wav = fixture.path().join("test.wav");
        const WAV: &[u8] = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x22\x56\0\0\x44\xac\0\0\x02\0\x10\0data\x04\0\0\0\x00\x80\xff\x7f";
        std::fs::write(&wav, WAV)?;
        std::fs::write(
            home.join("config.json"),
            serde_json::to_vec(&json!({
                "voice": {"executable":"/bin/sh", "args":["-c",
                    r#"/bin/cat >/dev/null; [ "$2" = "$PILSNER_SPEECH_MODELS_DIR" ] &&
                [ "$3" = private-tts ] && [ "$4" = private-voice ] &&
                [ "$5" = 7 ] && [ "$6" = 1.35 ] &&
                [ "$PILSNER_SPEECH_SPEED" = "$6" ] &&
                [ -z "${PILSNER_SPEECH_LANGUAGE+x}" ] && exec /bin/cat "$1""#,
                    "fixture",wav,"{modelsDir}","{model}","{voice}","{speakerId}","{speed}"]},
                "dictation": {"executable":"/bin/sh","args":["-c",
                    r#"/bin/cat >/dev/null; [ "$1" = "$PILSNER_SPEECH_MODELS_DIR" ] &&
                [ -z "${PILSNER_SPEECH_VOICE+x}" ] &&
                printf '%s/%s' "$2" "$3""#,
                    "fixture","{modelsDir}","{model}","{language}"]},
                "features": {
                    "localModelsDir":saved_root,
                    "dictation":{"enabled":true,"stt":{"provider":"local","model":"saved-dictation","language":"fr"}},
                    "voiceMode":{"enabled":true,
                        "stt":{"provider":"local","model":"saved-listener","language":"de"},
                        "tts":{"provider":"local","model":"saved-voice","voice":"saved-selection",
                            "speakerId":2,"speed":0.8}}
                }
            }))?,
        )?;
        let config = config::Settings::read(&home, None)?;
        let env = |name: &str| match name {
            "PILSNER_LOCAL_MODELS_DIR" => Some(environment_root.to_string_lossy().into_owned()),
            "PILSNER_DICTATION_LANGUAGE" => Some(" es ".into()),
            "PILSNER_VOICE_LANGUAGE" => Some(" ".into()),
            "PILSNER_DICTATION_LOCAL_STT_MODEL" => Some("private-dictation".into()),
            "PILSNER_VOICE_LOCAL_STT_MODEL" => Some("private-listener".into()),
            "PILSNER_VOICE_LOCAL_TTS_MODEL" => Some("private-tts".into()),
            "PILSNER_VOICE_LOCAL_TTS_VOICE" => Some("private-voice".into()),
            "PILSNER_VOICE_LOCAL_TTS_SPEAKER_ID" => Some("7".into()),
            "PILSNER_VOICE_LOCAL_TTS_SPEED" => Some("1.35".into()),
            "PASEO_VOICE_LANGUAGE" => Some("never-use".into()),
            _ => None,
        };
        let (view, override_names) = config.features.view_with(&config, &env);
        assert_eq!(view["voiceMode"]["tts"]["speakerId"], 2);
        assert_eq!(view["voiceMode"]["tts"]["speed"], 0.8);
        assert_eq!(
            override_names["features.voiceMode.stt.language"],
            "PILSNER_DICTATION_LANGUAGE"
        );
        assert_eq!(
            override_names["features.voiceMode.tts.speed"],
            "PILSNER_VOICE_LOCAL_TTS_SPEED"
        );
        let api = json!([view, override_names]).to_string();
        for private in ["private", "never-use", "saved root", "1.35", "/bin/sh"] {
            assert!(!api.contains(private), "{api}");
        }
        for (kind, expected) in [
            (Kind::Dictation, "private-dictation/es"),
            (Kind::VoiceIn, "private-listener/es"),
        ] {
            let backend = config
                .speech_backend_with(kind, &env)
                .context("missing local STT")?;
            assert_eq!(
                crate::dictation::recognize(&backend, 16000, vec![0; 8]).await?,
                expected
            );
        }
        let backend = config
            .speech_backend_with(Kind::VoiceOut, &env)
            .context("missing local TTS")?;
        assert_eq!(
            crate::voice::synthesize_backend(&backend, "fixture text").await?,
            WAV
        );
        let only_paseo = |name: &str| name.starts_with("PASEO_").then(|| "never-use".into());
        let backend = config
            .speech_backend_with(Kind::VoiceIn, &only_paseo)
            .context("missing saved STT")?;
        assert_eq!(
            crate::dictation::recognize(&backend, 16000, vec![0; 8]).await?,
            "saved-listener/de"
        );
        assert!(
            config
                .features
                .patched(&json!({"localModelsDir":"/private"}))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn advanced_speech_credential_fallback_is_origin_bound_and_site_specific() -> Result<()> {
        let mut config = config::Config::default();
        config.features = config.features.patched(&json!({
            "dictation":{"enabled":true,"stt":{"provider":"openai","model":"saved-model"}}
        }))?;
        let env = |name: &str| match name {
            "OPENAI_STT_API_KEY" => Some("stt-private-key".into()),
            "OPENAI_API_KEY" => Some("generic-private-key".into()),
            "PILSNER_STT_MODEL" => Some("hidden-model".into()),
            _ => None,
        };
        let Some(Backend::Openai { key, model, .. }) =
            config.speech_backend_with(Kind::Dictation, &env)
        else {
            anyhow::bail!("missing STT backend")
        };
        assert_eq!(key, "stt-private-key");
        assert_eq!(model, "hidden-model");
        let (view, names) = config.features.view_with(&config, &env);
        assert_eq!(names["features.dictation.stt.apiKey"], "OPENAI_STT_API_KEY");
        assert_eq!(view["dictation"]["stt"]["model"], "saved-model");
        assert!(!json!([view, names]).to_string().contains("private-key"));
        let moved = |name: &str| {
            if name == "OPENAI_BASE_URL" {
                Some("http://127.0.0.1:11220".into())
            } else {
                env(name)
            }
        };
        assert!(
            config
                .speech_backend_with(Kind::Dictation, &moved)
                .is_none()
        );
        config.features = config
            .features
            .patched(&json!({"dictation":{"stt":{"apiKey":"saved-key"}}}))?;
        let Some(Backend::Openai { key, url, .. }) =
            config.speech_backend_with(Kind::Dictation, &moved)
        else {
            anyhow::bail!("missing saved backend")
        };
        assert_eq!(key, "saved-key");
        assert!(canonical_origin(&url));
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
