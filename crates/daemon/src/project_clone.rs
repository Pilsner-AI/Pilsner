//! Validate clone transport and identity before accepting a project operation.
use anyhow::{Context, Result, ensure};
pub(crate) const LIMIT: u32 = 2;

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
mod operation;

pub(crate) const SUPPORTED: bool = cfg!(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple"
));

pub fn validate_clone_repository(repo: &str, protocol: Option<&str>) -> Result<()> {
    Repository::parse(repo, protocol).map(|_| ())
}

#[derive(Debug, PartialEq)]
pub(crate) struct Repository {
    pub display: String,
    pub name: String,
    pub remote: String,
}

impl Repository {
    pub(crate) fn parse(repo: &str, protocol: Option<&str>) -> Result<Self> {
        ensure!(
            matches!(protocol, None | Some("https" | "ssh")),
            "Unsupported clone protocol"
        );
        let repo = repo.trim();
        ensure!(
            !repo.is_empty() && repo.len() <= 512,
            "Invalid repository name"
        );
        let (path, prefix) = if let Some(path) = repo.strip_prefix("https://github.com/") {
            (path, "https://github.com/")
        } else if let Some(path) = repo.strip_prefix("git@github.com:") {
            (path, "git@github.com:")
        } else if let Some(path) = repo.strip_prefix("ssh://git@github.com/") {
            (path, "git@github.com:")
        } else if let Some(path) = repo.strip_prefix("ssh://git@ssh.github.com:443/") {
            (path, "ssh://git@ssh.github.com:443/")
        } else {
            (
                repo,
                match protocol {
                    Some("https") => "https://github.com/",
                    Some("ssh") => "git@github.com:",
                    _ => anyhow::bail!(
                        "Use a GitHub HTTPS or SSH URL, or specify --protocol for owner/repo"
                    ),
                },
            )
        };
        let path = path.strip_suffix('/').unwrap_or(path);
        let (owner, name) = path.split_once('/').context("Use a GitHub owner/repo")?;
        let name = name.strip_suffix(".git").unwrap_or(name);
        ensure!(
            !owner.is_empty()
                && owner.len() <= 39
                && !owner.starts_with('-')
                && !owner.ends_with('-')
                && owner
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !name.is_empty()
                && name.len() <= 100
                && !name.ends_with('.')
                && !name.eq_ignore_ascii_case(".git")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "Invalid GitHub repository. Use owner/repo without embedded credentials or extra path components"
        );
        let display = format!("{owner}/{name}");
        Ok(Self {
            remote: format!("{prefix}{display}.git"),
            name: name.into(),
            display,
        })
    }
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
pub(crate) use operation::execute;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_shorthand_and_full_remotes_before_reserving() -> Result<()> {
        let https = Repository::parse("pilsner-dev/example", Some("https"))?;
        assert_eq!(
            https,
            Repository::parse("https://github.com/pilsner-dev/example.git", Some("ssh"))?
        );
        assert_eq!(https.display, "pilsner-dev/example");
        let ssh = Repository::parse("pilsner-dev/example.git", Some("ssh"))?;
        assert_eq!(ssh.remote, "git@github.com:pilsner-dev/example.git");
        assert_eq!(
            ssh,
            Repository::parse("ssh://git@github.com/pilsner-dev/example", None)?
        );
        assert_ne!(https, ssh);
        assert!(Repository::parse("pilsner-dev/example", None).is_err());
        for invalid in [
            "owner/.",
            "owner/..",
            "owner/.git",
            "owner/.git.git",
            "one/two/three",
            "https://user:private@github.com/owner/repo",
            "file:///tmp/test",
            "https://other.invalid/owner/repo",
            "owner/repo?token=private",
            "owner/%2f",
            "owner/repo\nname",
            "-c/x",
            "owner/.GIT",
        ] {
            let error = Repository::parse(invalid, Some("https"))
                .unwrap_err()
                .to_string();
            assert!(!error.contains("private"));
        }
        Ok(())
    }
}
