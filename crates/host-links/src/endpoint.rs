use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};
use url::{Host, Url};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RelayEndpoint(Url);

impl RelayEndpoint {
    /// The credential-free relay address shown during pairing review.
    pub fn origin(&self) -> String {
        self.0.origin().ascii_serialization()
    }

    pub fn parse(value: &str) -> Result<Self> {
        value.parse()
    }

    pub(crate) fn route(&self, host: &str, server: bool, connection: Option<&str>) -> String {
        let mut url = self.0.clone();
        let mut query = url.query_pairs_mut();
        query.extend_pairs([
            ("v", "2"),
            ("role", if server { "server" } else { "client" }),
            ("serverId", host),
        ]);
        if let Some(connection) = connection {
            query.append_pair("connectionId", connection);
        }
        drop(query);
        url.into()
    }
}

impl FromStr for RelayEndpoint {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        ensure!(value.len() <= 2048, "relay URL is too long");
        let mut url = Url::parse(value)?;
        ensure!(
            url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "relay URL must omit credentials, query and fragment"
        );
        let loopback = match url.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        ensure!(
            url.scheme() == "wss" || (url.scheme() == "ws" && loopback),
            "relay must use wss (ws is available only for literal loopback addresses)"
        );
        if url.path() == "/" {
            url.set_path("/ws");
        }
        Ok(Self(url))
    }
}

impl TryFrom<String> for RelayEndpoint {
    type Error = anyhow::Error;
    fn try_from(value: String) -> Result<Self> {
        Self::parse(&value)
    }
}

impl From<RelayEndpoint> for String {
    fn from(value: RelayEndpoint) -> Self {
        value.0.into()
    }
}

impl fmt::Display for RelayEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
