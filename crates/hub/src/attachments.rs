//! Execution attachment contract adapted from Paseo Hub
//! hub/src/attachments/capabilities.ts and triggers/discord/attachments.ts (FSL-1.1-ALv2).
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_FILES: usize = 4;
pub(crate) const TTL_SECONDS: i64 = 15 * 60;

pub(crate) struct Attachment {
    pub source: String,
    pub provider: &'static str,
    pub filename: String,
    pub mime: Option<String>,
    pub size: Option<i64>,
    pub locator: Url,
}

#[derive(Deserialize, Serialize)]
pub struct AttachmentLink {
    pub id: String,
    pub filename: String,
    pub content_type: Option<String>,
    pub size: Option<i64>,
    pub url: String,
}

impl std::fmt::Debug for AttachmentLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentLink")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

pub(crate) fn locator(provider: &str, raw: &str) -> Option<Url> {
    if raw.len() > 2048 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let allowed = match provider {
        "discord" => {
            matches!(
                url.host_str(),
                Some("cdn.discordapp.com" | "media.discordapp.net")
            ) && url.path().starts_with("/attachments/")
        }
        "slack" => {
            url.host_str() == Some("files.slack.com") && url.path().starts_with("/files-pri/")
        }
        _ => false,
    };
    (allowed
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

pub(crate) fn mime(raw: &str) -> Option<String> {
    let (kind, subtype) = raw.split_once('/')?;
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    };
    (raw.len() <= 127 && token(kind) && token(subtype)).then(|| raw.to_ascii_lowercase())
}

pub(crate) fn filename(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 255 {
        return None;
    }
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, '"' | '/' | '\\') || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = sanitized.trim_matches([' ', '.']);
    Some(if safe.is_empty() {
        "attachment".into()
    } else {
        safe.into()
    })
}

fn parse_attachment(provider: &'static str, source: &str, item: &Value) -> Option<Attachment> {
    if source.is_empty() || source.len() > 255 || !source.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    let (name, mime_key, url_key) = match provider {
        "discord" => ("filename", "content_type", "url"),
        "slack" => ("name", "mimetype", "url_private_download"),
        _ => return None,
    };
    let size = match item.get("size") {
        Some(v) if !v.is_null() => {
            let n = v.as_u64()?;
            if n > MAX_BYTES as u64 {
                return None;
            }
            Some(n as i64)
        }
        _ => None,
    };
    Some(Attachment {
        source: source.into(),
        provider,
        filename: filename(item[name].as_str()?)?,
        mime: item[mime_key].as_str().and_then(mime),
        size,
        locator: locator(provider, item[url_key].as_str()?)?,
    })
}

pub(crate) fn discord(raw: &Value) -> Vec<Attachment> {
    let Some(options) = raw.pointer("/data/options").and_then(Value::as_array) else {
        return Vec::new();
    };
    let Some(resolved) = raw
        .pointer("/data/resolved/attachments")
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    options
        .iter()
        .filter(|option| option["type"] == 11)
        .filter_map(|option| {
            let source = option["value"].as_str()?;
            let item = resolved.get(source)?;
            (item["id"].as_str() == Some(source)).then_some(())?;
            parse_attachment("discord", source, item)
        })
        .take(MAX_FILES)
        .collect()
}

pub(crate) fn slack(raw: &Value) -> Vec<Attachment> {
    raw.pointer("/event/files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| parse_attachment("slack", item["id"].as_str()?, item))
        .take(MAX_FILES)
        .collect()
}
