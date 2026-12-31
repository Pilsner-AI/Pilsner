//! Translate host MCP settings once, before launching the native adapter.
use crate::{LaunchRequest, Provider, ProviderError};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use url::{Host, Url};

#[derive(Default)]
pub(crate) struct PrivateMcp {
    configured: bool,
    secrets: BTreeSet<String>,
}

impl PrivateMcp {
    pub(crate) fn configured(&self) -> bool {
        self.configured
    }

    pub(crate) fn remember(&mut self, secret: &str) {
        if !secret.is_empty() {
            self.secrets.insert(secret.to_owned());
        }
    }

    pub(crate) fn redact(&self, value: &mut Value) {
        if self.secrets.is_empty() {
            return;
        }
        match value {
            Value::String(text) => {
                for secret in &self.secrets {
                    if text == secret || (secret.len() >= 8 && text.contains(secret.as_str())) {
                        *text = text.replace(secret.as_str(), "[redacted]");
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.redact(item)),
            Value::Object(fields) => {
                if fields.keys().any(|key| {
                    self.secrets.iter().any(|secret| {
                        key == secret || (secret.len() >= 8 && key.contains(secret.as_str()))
                    })
                }) {
                    fields.clear();
                    return;
                }
                fields.values_mut().for_each(|item| self.redact(item));
            }
            _ => {}
        }
    }
}

pub(crate) fn prepare(request: &mut LaunchRequest) -> Result<PrivateMcp, ProviderError> {
    let Some(raw) = request.mcp_servers.take() else {
        return Ok(PrivateMcp::default());
    };
    let (native, private) = translate(request.provider, &raw)?;
    request.mcp_servers = native;
    Ok(private)
}

/// Validate a generic session MCP map without starting or probing a provider.
pub fn validate_mcp_servers(raw: &Value) -> Result<(), ProviderError> {
    translate(Provider::Acp, raw).map(|_| ())
}

fn translate(
    provider: Provider,
    raw: &Value,
) -> Result<(Option<Value>, PrivateMcp), ProviderError> {
    let servers = raw
        .as_object()
        .ok_or_else(|| invalid("expected a server map"))?;
    if servers.is_empty() {
        return Ok((None, PrivateMcp::default()));
    }
    if servers.len() > 32 || serde_json::to_vec(&raw).map_or(true, |v| v.len() > 256 * 1024) {
        return Err(invalid("server configuration exceeds its size limit"));
    }
    if !matches!(provider, Provider::Codex | Provider::Acp | Provider::Claude) {
        return Err(ProviderError::Unsupported(
            "custom MCP servers; choose Codex, Claude Code or an ACP provider supporting the requested transport",
        ));
    }
    let mut private = PrivateMcp {
        configured: true,
        ..Default::default()
    };
    let mut codex = Map::new();
    let mut acp = Vec::new();
    for (name, config) in servers {
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err(invalid("invalid server name"));
        }
        let cfg = config
            .as_object()
            .ok_or_else(|| invalid("expected a server definition"))?;
        // Only Claude Code receives the optional alwaysLoad hint.
        if cfg
            .get("alwaysLoad")
            .is_some_and(|value| !value.is_boolean())
        {
            return Err(invalid("alwaysLoad must be boolean"));
        }
        match cfg.get("type").and_then(Value::as_str) {
            Some("stdio") => {
                if !cfg.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "type" | "command" | "args" | "env" | "alwaysLoad"
                    )
                }) {
                    return Err(invalid("unexpected stdio server setting"));
                }
                let valid_text = |value: &Value| {
                    value
                        .as_str()
                        .is_some_and(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
                };
                let command = cfg
                    .get("command")
                    .filter(|v| valid_text(v) && v.as_str().is_some_and(|s| !s.trim().is_empty()))
                    .ok_or_else(|| invalid("invalid stdio command"))?;
                let args = match cfg.get("args") {
                    None => &[][..],
                    Some(args) => args
                        .as_array()
                        .filter(|items| items.len() <= 64 && items.iter().all(valid_text))
                        .map(Vec::as_slice)
                        .ok_or_else(|| invalid("invalid stdio arguments"))?,
                };
                let env = string_map(cfg.get("env"), false, &mut private)?;
                if provider == Provider::Codex {
                    codex.insert(
                        name.clone(),
                        json!({"command":command,"args":args,"env":env}),
                    );
                } else if provider == Provider::Acp {
                    acp.push(json!({"name":name,"command":command,"args":args,"env":pairs(&env)}));
                }
            }
            Some(kind @ ("http" | "sse")) => {
                if kind == "sse" && provider == Provider::Codex {
                    return Err(ProviderError::Unsupported(
                        "legacy SSE MCP; configure a streamable HTTP endpoint instead",
                    ));
                }
                if !cfg
                    .keys()
                    .all(|key| matches!(key.as_str(), "type" | "url" | "headers" | "alwaysLoad"))
                {
                    return Err(invalid("unexpected HTTP or SSE server setting"));
                }
                let url = cfg.get("url").and_then(Value::as_str).filter(|s| valid_url(s))
                    .ok_or_else(|| invalid("use an HTTPS URL or an HTTP loopback URL without credentials or a fragment"))?;
                private.remember(url);
                let headers = string_map(cfg.get("headers"), true, &mut private)?;
                if provider == Provider::Codex {
                    codex.insert(name.clone(), json!({"url":url,"http_headers":headers}));
                } else if provider == Provider::Acp {
                    acp.push(json!({"type":kind,"name":name,"url":url,"headers":pairs(&headers)}));
                }
            }
            _ => {
                return Err(invalid(
                    "unsupported transport; use stdio, HTTP, or supported ACP SSE",
                ));
            }
        }
    }
    let native = match provider {
        Provider::Codex => Value::Object(codex),
        Provider::Claude => raw.clone(),
        _ => Value::Array(acp),
    };
    Ok((Some(native), private))
}

pub(crate) fn check_acp(servers: &[Value], (http, sse): (bool, bool)) -> Result<(), ProviderError> {
    for server in servers {
        match server["type"].as_str() {
            Some("http") if !http => {
                return Err(ProviderError::Unsupported(
                    "ACP HTTP MCP; choose an ACP provider that advertises HTTP MCP or remove the HTTP server",
                ));
            }
            Some("sse") if !sse => {
                return Err(ProviderError::Unsupported(
                    "ACP SSE MCP; choose an ACP provider that advertises SSE MCP or remove the SSE server",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn valid_url(raw: &str) -> bool {
    let Some((scheme, rest)) = raw.split_once("://") else {
        return false;
    };
    if !matches!(scheme, "http" | "https")
        || raw.len() > 8192
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        || rest
            .split(['/', '?', '#'])
            .next()
            .is_none_or(|authority| authority.is_empty() || authority.contains('@'))
    {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.fragment().is_some() || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.host() {
        Some(host) if scheme == "https" => !matches!(host, Host::Domain("")),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(host)) => host == "localhost",
        None => false,
    }
}

fn string_map(
    value: Option<&Value>,
    headers: bool,
    private: &mut PrivateMcp,
) -> Result<Map<String, Value>, ProviderError> {
    let Some(value) = value else {
        return Ok(Map::new());
    };
    let description = if headers {
        "invalid HTTP headers"
    } else {
        "invalid stdio environment"
    };
    let object = value
        .as_object()
        .filter(|obj| obj.len() <= 64)
        .ok_or_else(|| invalid(description))?;
    let mut names = BTreeSet::new();
    let mut size = 0;
    for (name, value) in object {
        let Some(text) = value.as_str() else {
            return Err(invalid(description));
        };
        size += name.len() + text.len();
        let valid = if headers {
            !name.is_empty()
                && name.len() <= 256
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&b))
                && names.insert(name.to_ascii_lowercase())
                && text.bytes().all(|b| b == b'\t' || (b >= 32 && b != 127))
        } else {
            !name.is_empty() && !name.contains(['=', '\0']) && !text.contains('\0')
        };
        if !valid || size > 32 * 1024 {
            return Err(invalid(description));
        }
        private.remember(text);
        if headers
            && name.eq_ignore_ascii_case("authorization")
            && let Some((_, token)) = text.split_once(' ')
        {
            private.remember(token.trim());
        }
    }
    Ok(object.clone())
}

fn pairs(object: &Map<String, Value>) -> Vec<Value> {
    object
        .iter()
        .map(|(name, value)| json!({"name":name,"value":value}))
        .collect()
}

fn invalid(reason: &str) -> ProviderError {
    ProviderError::Protocol(format!("invalid MCP configuration: {reason}"))
}
