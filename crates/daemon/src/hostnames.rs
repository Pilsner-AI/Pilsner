//! Optional HTTP authority policy. This does not change listener or authentication settings.
use anyhow::{Result, ensure};
use axum::{
    extract::{Request, State},
    http::{StatusCode, header::HOST, uri::Authority},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{net::IpAddr, sync::Arc};

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub(crate) enum Hostnames {
    Any(bool),
    Names(Vec<String>),
}

/// Convert the onboarding CLI's comma-separated patterns to the daemon config value.
pub fn parse_hostnames(input: &str) -> Result<serde_json::Value> {
    Ok(serde_json::to_value(Hostnames::from_list(input)?)?)
}

fn dns_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 253
        && value.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn hostname(raw: &str) -> Option<String> {
    let value = raw.strip_suffix('.').unwrap_or(raw);
    if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        return inner
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(|ip| ip.to_string());
    }
    if let Ok(ip) = value.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    dns_name(value).then(|| value.to_ascii_lowercase())
}

fn pattern(raw: &str) -> Option<String> {
    if let Some(suffix) = raw.strip_prefix('.') {
        let suffix = suffix.strip_suffix('.').unwrap_or(suffix);
        return (dns_name(suffix) && suffix.parse::<IpAddr>().is_err())
            .then(|| format!(".{}", suffix.to_ascii_lowercase()));
    }
    hostname(raw).filter(|name| !matches!(name.as_str(), "true" | "false"))
}

impl Hostnames {
    pub(crate) fn from_list(input: &str) -> Result<Self> {
        ensure!(input.len() <= 8192, "too many hostname patterns");
        let input = input.trim();
        if input.eq_ignore_ascii_case("true") {
            return Ok(Self::Any(true));
        }
        let names = input
            .split(',')
            .map(|name| pattern(name.trim()))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| anyhow::anyhow!("invalid hostname pattern"))?;
        let result = Self::Names(names);
        result.validate()?;
        Ok(result)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let Self::Names(names) = self else {
            ensure!(
                matches!(self, Self::Any(true)),
                "hostnames must be true or a list"
            );
            return Ok(());
        };
        ensure!(names.len() <= 64, "too many hostname patterns");
        ensure!(
            names.iter().all(|name| pattern(name).is_some()),
            "invalid hostname pattern"
        );
        Ok(())
    }

    fn default_allows(host: &str) -> bool {
        host.parse::<IpAddr>().is_ok() || host == "localhost" || host.ends_with(".localhost")
    }

    fn allows(&self, host: &str) -> bool {
        matches!(self, Self::Any(true))
            || Self::default_allows(host)
            || matches!(self, Self::Names(names) if names.iter().filter_map(|name| pattern(name)).any(|name| {
                if let Some(suffix) = name.strip_prefix('.') {
                    host == suffix
                        || host.strip_suffix(suffix).is_some_and(|left| left.ends_with('.'))
                } else {
                    name == host
                }
            }))
    }
}

fn authority_parts(value: &Authority) -> Option<(String, Option<u16>)> {
    let raw = value.as_str();
    let host = value.host();
    if raw.contains('@') {
        return None;
    }
    let port = match raw.strip_prefix(host)? {
        "" => None,
        rest => {
            let port = rest.strip_prefix(':')?;
            if !port.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            Some(port.parse().ok()?)
        }
    };
    Some((hostname(host)?, port))
}

pub(crate) async fn check(
    State(host): State<Arc<crate::Host>>,
    request: Request,
    next: Next,
) -> Response {
    let saved = host.config.read().await.hostnames.clone();
    let extra = host.deployment.hostnames.as_ref();
    let web_enabled = host.deployment.web.is_some();
    if saved.is_none() && extra.is_none() && !web_enabled {
        return next.run(request).await;
    }
    let mut headers = request.headers().get_all(HOST).iter();
    let header = match headers.next() {
        Some(raw) => match raw
            .to_str()
            .ok()
            .and_then(|raw| raw.parse::<Authority>().ok())
            .as_ref()
            .and_then(authority_parts)
        {
            Some(parts) => Some(parts),
            None => return StatusCode::BAD_REQUEST.into_response(),
        },
        None => None,
    };
    if headers.next().is_some() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let parts = match request.uri().authority() {
        Some(uri) => {
            let parts = authority_parts(uri);
            if header.is_some() && header != parts {
                return StatusCode::BAD_REQUEST.into_response();
            }
            parts
        }
        None => header,
    };
    match parts {
        Some((name, _))
            if saved.as_ref().is_some_and(|policy| policy.allows(&name))
                || extra.is_some_and(|policy| policy.allows(&name))
                || saved.is_none() && extra.is_none() && Hostnames::default_allows(&name) =>
        {
            next.run(request).await
        }
        Some(_) => StatusCode::FORBIDDEN.into_response(),
        None => StatusCode::BAD_REQUEST.into_response(),
    }
}
