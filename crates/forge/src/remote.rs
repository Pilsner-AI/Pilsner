use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Forge {
    Github,
    Gitlab,
    Gitea,
    Forgejo,
    Codeberg,
}

impl Forge {
    pub(crate) fn tea(self) -> bool {
        matches!(self, Self::Gitea | Self::Forgejo | Self::Codeberg)
    }
}

#[derive(Clone, Default)]
pub struct Hosts(BTreeMap<String, (Forge, String)>);

impl Hosts {
    /// Trust an explicitly configured host (or SSH alias) for a forge.
    /// `web_host` is the authority an authorized tool should contact.
    pub fn insert(&mut self, remote_host: &str, forge: Forge, web_host: &str) -> Result<()> {
        self.0
            .insert(authority(remote_host)?, (forge, authority(web_host)?));
        Ok(())
    }

    fn lookup(&self, remote: &str) -> Option<(Forge, String)> {
        if let Some(config) = self.0.get(remote) {
            return Some(config.clone());
        }
        let forge = match remote {
            "github.com" | "ssh.github.com" => Forge::Github,
            "gitlab.com" => Forge::Gitlab,
            "gitea.com" => Forge::Gitea,
            "codeberg.org" => Forge::Codeberg,
            _ => return None,
        };
        let web = if remote == "ssh.github.com" {
            "github.com"
        } else {
            remote
        };
        Some((forge, web.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    forge: Forge,
    host: String,
    project_path: String,
}

impl Repository {
    pub fn parse(remote: &str, hosts: &Hosts) -> Result<Self> {
        ensure!(
            remote.len() <= 2048 && !remote.chars().any(char::is_control),
            "invalid Git remote"
        );
        let (host, path) = if remote.contains("://") {
            let url = Url::parse(remote).context("invalid Git remote URL")?;
            ensure!(
                matches!(url.scheme(), "https" | "http" | "ssh" | "git"),
                "unsupported Git remote transport"
            );
            ensure!(
                url.query().is_none() && url.fragment().is_none(),
                "Git remote must omit query and fragment"
            );
            let hostname = url
                .host()
                .context("Git remote has no hostname")?
                .to_string();
            let host = if matches!(url.scheme(), "https" | "http") {
                url.port()
                    .map_or(hostname.clone(), |port| format!("{hostname}:{port}"))
            } else {
                hostname
            };
            let slash = url.path().trim_matches('/').to_owned();
            (host, slash)
        } else {
            let (left, right) = remote.split_once(':').context("not a network Git remote")?;
            ensure!(
                !left.contains(['/', '\\']) && !right.contains(':'),
                "invalid SCP Git remote"
            );
            let host = left.rsplit_once('@').map_or(left, |(_, host)| host);
            (host.to_owned(), right.trim_matches('/').to_owned())
        };
        let host = authority(&host)?;
        let (forge, web) = hosts
            .lookup(&host)
            .context("Git remote has no configured forge")?;
        let path = path.strip_suffix(".git").unwrap_or(&path);
        let parts: Vec<_> = path.split('/').collect();
        ensure!(
            (2..=16).contains(&parts.len())
                && (forge == Forge::Gitlab || parts.len() == 2)
                && parts.iter().all(|v| piece(v)),
            "invalid forge project path"
        );
        Ok(Self {
            forge,
            host: web,
            project_path: path.to_owned(),
        })
    }

    pub fn forge(&self) -> Forge {
        self.forge
    }
    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn project_path(&self) -> &str {
        &self.project_path
    }
    pub(crate) fn encoded_path(&self) -> String {
        self.project_path.replace('/', "%2F")
    }
}

pub(crate) fn piece(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 128
        && v != "."
        && v != ".."
        && !v.starts_with('-')
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(crate) fn authority(input: &str) -> Result<String> {
    ensure!(
        !input.is_empty() && input.len() <= 253 && !input.contains(['/', '\\', '?', '#', '@', '%']),
        "invalid forge authority"
    );
    let url = Url::parse(&format!("https://{input}/"))?;
    let host = url
        .host_str()
        .context("forge authority has no host")?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    ensure!(
        !host.is_empty() && (host.starts_with('[') || host.split('.').all(piece)),
        "invalid forge authority"
    );
    Ok(url
        .port()
        .map_or(host.clone(), |port| format!("{host}:{port}")))
}
