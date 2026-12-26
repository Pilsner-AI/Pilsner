//! Serve a same-origin connection hint. Proxy headers never confer authority.
use anyhow::{Context, Result, ensure};
use axum::{
    extract::ConnectInfo,
    http::{HeaderMap, header},
    response::Html,
    routing::{MethodRouter, get},
};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
};

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub(super) enum Proxies {
    All(bool),
    Ranges(Vec<String>),
}

fn range_matches(range: &str, peer: IpAddr) -> Option<bool> {
    let peer = peer.to_canonical();
    Some(match range {
        "loopback" => peer.is_loopback(),
        "linklocal" => match peer {
            IpAddr::V4(ip) => ip.is_link_local(),
            IpAddr::V6(ip) => ip.is_unicast_link_local(),
        },
        "uniquelocal" => match peer {
            IpAddr::V4(ip) => ip.is_private(),
            IpAddr::V6(ip) => ip.is_unique_local(),
        },
        value => match value.parse::<IpAddr>() {
            Ok(ip) => ip.to_canonical() == peer,
            Err(_) => value.parse::<IpNet>().ok()?.contains(&peer),
        },
    })
}

impl Proxies {
    pub(super) fn parse(value: &str) -> Result<Self> {
        let proxies = match value.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Self::All(true),
            "0" | "false" | "no" | "off" => Self::Ranges(vec![]),
            _ => Self::Ranges(value.split(',').map(|v| v.trim().to_owned()).collect()),
        };
        proxies.validate()?;
        Ok(proxies)
    }

    pub(super) fn validate(&self) -> Result<()> {
        let valid = match self {
            Self::All(allow) => *allow,
            Self::Ranges(ranges) => {
                ranges.len() <= 64
                    && ranges.iter().all(|range| {
                        range.len() <= 64
                            && range_matches(range, IpAddr::from([127, 0, 0, 1])).is_some()
                    })
            }
        };
        ensure!(
            valid,
            "trustedProxies must be true or a list of IP addresses, networks or named ranges"
        );
        Ok(())
    }

    fn trusts(&self, peer: IpAddr) -> bool {
        match self {
            Self::All(allow) => *allow,
            Self::Ranges(ranges) => ranges.iter().any(|r| range_matches(r, peer) == Some(true)),
        }
    }
}

fn forwarded_tls(headers: &HeaderMap, peer: IpAddr, proxies: Option<&Proxies>) -> bool {
    let mut protocols = headers.get_all("x-forwarded-proto").iter();
    protocols
        .next()
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"))
        && protocols.next().is_none()
        && proxies.map_or_else(
            || peer.to_canonical().is_loopback(),
            |policy| policy.trusts(peer),
        )
}

fn document(index: &str, forwarded: bool) -> axum::body::Bytes {
    let Some(offset) = index.to_ascii_lowercase().find("</head>") else {
        return index.to_owned().into();
    };
    // Use the browser's authority, never X-Forwarded-Host or interpolated headers.
    let script = format!(
        r#"<script>(()=>{{const useTls={forwarded}||location.protocol==="https:";window.__PASEO_INITIAL_DAEMON_CONNECTION__={{listen:location.hostname+":"+(location.port||(useTls?"443":"80")),useTls}}}})()</script>"#
    );
    format!("{}{}{}", &index[..offset], script, &index[offset..]).into()
}

pub(super) fn service(dir: &Path, host: Arc<crate::Host>) -> Result<MethodRouter> {
    let path = dir.join("index.html");
    ensure!(
        path.metadata()?.len() <= 8 * 1024 * 1024,
        "web index exceeds 8 MiB"
    );
    let index = std::fs::read_to_string(path).context("read web index")?;
    let direct = document(&index, false);
    let secure = document(&index, true);
    Ok(get(
        move |ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap| {
            let (host, direct, secure) = (host.clone(), direct.clone(), secure.clone());
            async move {
                let config = host.config.read().await;
                let proxies = host
                    .deployment
                    .trusted_proxies
                    .as_ref()
                    .or(config.trusted_proxies.as_ref());
                let tls = forwarded_tls(&headers, peer.ip(), proxies);
                (
                    [(header::CACHE_CONTROL, "private, no-store")],
                    Html(if tls { secure } else { direct }),
                )
            }
        },
    ))
}
