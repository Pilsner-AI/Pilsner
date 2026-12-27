use crate::git;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

const MAX_NUMBER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum CheckoutSource {
    ChangeRequest {
        forge: Option<String>,
        number: u64,
        #[serde(rename = "projectPath")]
        project_path: Option<String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Forge {
    GitHub,
    GitLab,
    Gitea,
}

impl Forge {
    fn explicit(name: &str) -> Result<Self> {
        match name {
            "github" => Ok(Self::GitHub),
            "gitlab" => Ok(Self::GitLab),
            "gitea" | "codeberg" | "forgejo" => Ok(Self::Gitea),
            _ => bail!("Unsupported change request forge"),
        }
    }

    fn infer(host: &str) -> Option<Self> {
        match host.to_ascii_lowercase().as_str() {
            "github.com" => Some(Self::GitHub),
            "gitlab.com" => Some(Self::GitLab),
            "gitea.com" | "git.gitea.com" | "codeberg.org" => Some(Self::Gitea),
            _ => None,
        }
    }

    fn reference(self, number: u64) -> String {
        let namespace = match self {
            Self::GitHub | Self::Gitea => "pull",
            Self::GitLab => "merge-requests",
        };
        format!("refs/{namespace}/{number}/head")
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ChangeRequest<'a> {
    pub(crate) number: u64,
    forge: Option<Forge>,
    project_path: Option<&'a str>,
}

impl CheckoutSource {
    pub(crate) fn request(&self) -> Result<ChangeRequest<'_>> {
        let Self::ChangeRequest {
            forge,
            number,
            project_path,
        } = self;
        check_number(*number)?;
        if let Some(path) = project_path {
            ensure!(valid_project(path), "Invalid change request project path");
        }
        Ok(ChangeRequest {
            number: *number,
            forge: forge.as_deref().map(Forge::explicit).transpose()?,
            project_path: project_path.as_deref(),
        })
    }
}

impl ChangeRequest<'_> {
    pub(crate) fn label(self) -> &'static str {
        match self.forge {
            Some(Forge::GitHub | Forge::Gitea) => "PR",
            Some(Forge::GitLab) => "MR",
            None => "change request",
        }
    }

    pub(crate) fn legacy_github(number: u64) -> Result<Self> {
        check_number(number)?;
        Ok(Self {
            number,
            forge: Some(Forge::GitHub),
            project_path: None,
        })
    }

    pub(crate) async fn fetch(self, repo: &Path, approved_origin: Option<&str>) -> Result<String> {
        let url = git::origin_url(repo).await?;
        if let Some(approved) = approved_origin {
            ensure!(
                url == approved && approved.starts_with("https://"),
                "Approved repository origin changed"
            );
        }
        let origin = Origin::parse(&url).context("Unsupported registered repository origin")?;
        let forge = self.match_origin(&origin)?;
        git::fetch_change_head(
            repo,
            origin.protocol,
            &forge.reference(self.number),
            approved_origin,
        )
        .await
    }

    fn match_origin(self, origin: &Origin<'_>) -> Result<Forge> {
        if let Some(path) = self.project_path {
            ensure!(
                origin.project == Some(path),
                "Change request project does not match the registered repository origin"
            );
        }
        let inferred = origin.host.and_then(Forge::infer);
        ensure!(
            self.forge
                .zip(inferred)
                .is_none_or(|(explicit, inferred)| explicit == inferred),
            "Change request forge does not match the registered repository origin"
        );
        self.forge
            .or(inferred)
            .context("Specify a forge for this registered repository origin")
    }
}

fn check_number(number: u64) -> Result<()> {
    ensure!(
        (1..=MAX_NUMBER).contains(&number),
        "Invalid change request number"
    );
    Ok(())
}

struct Origin<'a> {
    protocol: &'static str,
    host: Option<&'a str>,
    project: Option<&'a str>,
}

impl<'a> Origin<'a> {
    fn parse(url: &'a str) -> Option<Self> {
        if Path::new(url).is_absolute()
            || url
                .strip_prefix("file://")
                .is_some_and(|path| Path::new(path).is_absolute())
        {
            return Some(Self {
                protocol: "file",
                host: None,
                project: None,
            });
        }
        let (protocol, authority, project) = if let Some((scheme, rest)) = url.split_once("://") {
            let protocol = match scheme {
                "http" => "http",
                "https" => "https",
                "ssh" => "ssh",
                _ => return None,
            };
            let (authority, path) = rest.split_once('/')?;
            (protocol, authority, path)
        } else {
            // Git's scp syntax: [user@]host:owner/repository.
            let (authority, path) = url.split_once(':')?;
            ("ssh", authority, path.trim_start_matches('/'))
        };
        let authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let host = if let Some(ipv6) = authority.strip_prefix('[') {
            let (address, port) = ipv6.split_once(']')?;
            address.parse::<std::net::Ipv6Addr>().ok()?;
            valid_port_suffix(port).then_some(address)?
        } else {
            let (host, port) = authority
                .split_once(':')
                .map_or((authority, ""), |(host, _)| {
                    (host, &authority[host.len()..])
                });
            if host.is_empty()
                || !host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
                || !valid_port_suffix(port)
            {
                return None;
            }
            host
        };
        let project = project.trim_end_matches('/');
        let project = project.strip_suffix(".git").unwrap_or(project);
        valid_project(project).then_some(Self {
            protocol,
            host: Some(host),
            project: Some(project),
        })
    }
}

fn valid_port_suffix(suffix: &str) -> bool {
    suffix.is_empty()
        || suffix
            .strip_prefix(':')
            .is_some_and(|s| s.parse::<u16>().is_ok())
}

fn valid_project(path: &str) -> bool {
    path.len() <= 512
        && path.contains('/')
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forge_resolution_matches_only_the_selected_origin() {
        for (url, expected, path) in [
            (
                "git@github.com:owner/project.git",
                "refs/pull/4/head",
                "owner/project",
            ),
            (
                "https://gitlab.com/group/sub/project.git",
                "refs/merge-requests/4/head",
                "group/sub/project",
            ),
            (
                "ssh://git@codeberg.org:2222/owner/project.git",
                "refs/pull/4/head",
                "owner/project",
            ),
        ] {
            let origin = Origin::parse(url).unwrap();
            let request = ChangeRequest {
                number: 4,
                forge: None,
                project_path: Some(path),
            };
            assert_eq!(
                request.match_origin(&origin).unwrap().reference(4),
                expected
            );
            assert!(
                ChangeRequest {
                    project_path: Some("different/project"),
                    ..request
                }
                .match_origin(&origin)
                .is_err()
            );
        }
        let origin = Origin::parse("https://github.com/owner/project").unwrap();
        assert!(
            ChangeRequest {
                number: 1,
                forge: Some(Forge::GitLab),
                project_path: None
            }
            .match_origin(&origin)
            .is_err()
        );
        let other = Origin::parse("https://github.com.attacker.invalid/owner/project").unwrap();
        assert!(
            ChangeRequest {
                number: 1,
                forge: None,
                project_path: None
            }
            .match_origin(&other)
            .is_err()
        );
        for url in [
            "ext::malicious.git",
            "file://other-host/repo",
            "git://github.com/owner/project",
            "https://github.com/owner/../project",
        ] {
            assert!(Origin::parse(url).is_none(), "{url}");
        }
    }
}
