//! Keep repository equivalence separate from the ID used for local mutations.
use pilsner_domain::Project;
use pilsner_forge::{Forge, Hosts, Repository};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

type Cached = (Instant, Option<String>);
static CACHE: LazyLock<Mutex<HashMap<PathBuf, Cached>>> = LazyLock::new(Mutex::default);

pub(super) fn key(project: &Project) -> String {
    // A deliberately registered subdirectory can be a distinct placement even
    // though it has no .git marker of its own.
    let path = Path::new(&project.root);
    {
        let entries = CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, key)) = entries.get(path)
            && at.elapsed() < Duration::from_secs(5)
        {
            return key.clone().unwrap_or_else(|| project.id.clone());
        }
    }
    let key = pilsner_workspaces::project_origin::read(path)
        .and_then(|(remote, subdir)| normalize(&remote, &subdir));
    let mut entries = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if entries.len() >= 512 {
        entries.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(5));
    }
    if entries.len() < 512 {
        entries.insert(path.to_owned(), (Instant::now(), key.clone()));
    }
    key.unwrap_or_else(|| project.id.clone())
}

fn normalize(remote: &str, subdir: &Path) -> Option<String> {
    // Forge parsing never returns user info. Decline ambiguous transport ports
    // rather than grouping repositories whose services share a hostname.
    if let Some(authority) = remote
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next())
        .map(|authority| authority.rsplit('@').next().unwrap_or(authority))
        && authority.contains(':')
        && authority != "ssh.github.com:443"
    {
        return None;
    }
    let repository = Repository::parse(remote, &Hosts::default()).ok()?;
    let project = match repository.forge() {
        Forge::Github => repository.project_path().to_ascii_lowercase(),
        _ => repository.project_path().to_owned(),
    };
    let mut key = format!("remote:{}/{project}", repository.host());
    if !subdir.as_os_str().is_empty() {
        let subdir = subdir.to_str()?;
        if subdir.chars().any(char::is_control) || subdir.contains(['#', '\\']) {
            return None;
        }
        key.push('#');
        key.push_str(subdir);
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_transports_without_leaking_credentials_or_merging_other_placements() {
        let root = normalize(
            "https://user:password@github.com/Owner/App.git",
            Path::new(""),
        )
        .unwrap();
        assert_eq!(root, "remote:github.com/owner/app");
        assert_eq!(
            normalize("git@github.com:owner/app.git", Path::new("")),
            Some(root.clone())
        );
        assert_eq!(
            normalize("ssh://git@ssh.github.com:443/owner/app.git", Path::new("")),
            Some(root.clone())
        );
        assert_ne!(
            normalize("git@github.com:other/app.git", Path::new("")),
            Some(root.clone())
        );
        assert_ne!(
            normalize("git@github.com:owner/app.git", Path::new("packages/app")),
            Some(root)
        );
        assert!(normalize("ssh://git@github.com:8822/owner/app.git", Path::new("")).is_none());
    }
}
