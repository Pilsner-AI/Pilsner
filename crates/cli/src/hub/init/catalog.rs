use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{collections::BTreeSet, path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

const MAX_CONNECTIONS: usize = 128;
const MAX_REPOSITORIES: usize = 512;
const MAX_ORIGIN: usize = 512;

pub(super) struct Choice {
    pub label: String,
    pub source: &'static str,
    pub connection: String,
    pub repo: Option<String>,
}

pub(super) async fn choices(resources: &Value, cwd: &Path) -> Result<Vec<Choice>> {
    let github = entries(resources, "github")?;
    let repo = if github.is_empty() {
        None
    } else {
        origin(cwd).await
    };
    let mut choices = Vec::new();
    let mut github_slugs = BTreeSet::new();
    for entry in github {
        let slug = connection(entry, &mut github_slugs)?;
        let repositories = entry["repositories"]
            .as_array()
            .filter(|items| items.len() <= MAX_REPOSITORIES)
            .context("Invalid GitHub repository list")?;
        let mut names = BTreeSet::new();
        for item in repositories {
            let name = item
                .as_str()
                .filter(|value| valid_repo(value))
                .context("Invalid GitHub repository name")?;
            ensure!(names.insert(name), "Duplicate GitHub repository");
        }
        if let Some(repo) = repo.as_ref().filter(|name| names.contains(name.as_str())) {
            choices.push(Choice {
                label: format!("GitHub - {repo}"),
                source: "github.issue_comment_created",
                connection: slug.to_owned(),
                repo: Some(repo.clone()),
            });
        }
    }
    for (provider, name, brand, source) in [
        ("slack", "teamName", "Slack", "slack.mention"),
        ("discord", "guildName", "Discord", "discord.mention"),
    ] {
        let mut seen = BTreeSet::new();
        for entry in entries(resources, provider)? {
            let slug = connection(entry, &mut seen)?;
            let label = entry[name]
                .as_str()
                .filter(|name| valid_label(name))
                .context("Invalid Hub connection display name")?;
            choices.push(Choice {
                label: format!("{brand} - {label}"),
                source,
                connection: slug.to_owned(),
                repo: None,
            });
        }
    }
    Ok(choices)
}

fn entries<'a>(resources: &'a Value, provider: &str) -> Result<&'a [Value]> {
    resources[provider]
        .as_array()
        .filter(|items| items.len() <= MAX_CONNECTIONS)
        .map(Vec::as_slice)
        .context("Invalid Hub connection list")
}

fn connection<'a>(entry: &'a Value, seen: &mut BTreeSet<&'a str>) -> Result<&'a str> {
    let slug = entry["slug"]
        .as_str()
        .filter(|slug| {
            slug.len() <= 64
                && slug.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && slug
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
        })
        .context("Invalid Hub connection slug")?;
    ensure!(seen.insert(slug), "Duplicate Hub connection slug");
    Ok(slug)
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 128
        && label == label.trim()
        && !label.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

fn valid_repo(repo: &str) -> bool {
    repo.split_once('/').is_some_and(|(owner, name)| {
        !owner.is_empty()
            && owner.len() <= 39
            && !owner.starts_with('-')
            && !owner.ends_with('-')
            && owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !name.is_empty()
            && name.len() <= 100
            && !matches!(name, "." | "..")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    })
}

fn github_repo(url: &str) -> Option<&str> {
    let repo = [
        "https://github.com/",
        "ssh://git@github.com/",
        "git@github.com:",
    ]
    .iter()
    .find_map(|prefix| url.strip_prefix(prefix))?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    valid_repo(repo).then_some(repo)
}

async fn origin(cwd: &Path) -> Option<String> {
    // Query only the local repository config; URL rewrites and include files
    // cannot substitute a different origin.
    let mut cmd = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(name);
        }
    }
    let mut child = cmd
        .current_dir(cwd)
        .args([
            "config",
            "--local",
            "--no-includes",
            "--null",
            "--get-all",
            "remote.origin.url",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?.take((MAX_ORIGIN + 1) as u64);
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).await.ok()?;
        if bytes.len() > MAX_ORIGIN || !child.wait().await.ok()?.success() {
            return None;
        }
        let url = std::str::from_utf8(bytes.strip_suffix(&[0])?).ok()?;
        github_repo(url).map(str::to_owned)
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_only_literal_public_github_origins() {
        for url in [
            "https://github.com/Example/my-repo.git",
            "git@github.com:Example/my-repo",
            "ssh://git@github.com/Example/my-repo.git",
        ] {
            assert_eq!(github_repo(url), Some("Example/my-repo"));
        }
        for url in [
            "https://github.com.evil.test/Example/repo",
            "https://user@github.com/Example/repo",
            "https://github.com:443/Example/repo",
            "https://github.com/Example/repo?token=secret",
            "https://github.com/Example%2frepo",
            "https://github.com/Example/..",
            "git@example.test:Example/repo",
            "ssh://user@github.com/Example/repo",
            "Example/repo",
        ] {
            assert_eq!(github_repo(url), None, "{url}");
        }
    }

    #[tokio::test]
    async fn chooses_catalog_matches_and_preserves_safe_display_names() -> Result<()> {
        let temp = tempfile::tempdir()?;
        for args in [
            &["init", "-q"][..],
            &[
                "config",
                "--local",
                "remote.origin.url",
                "https://github.com/Example/right.git",
            ],
        ] {
            let status = Command::new("git")
                .current_dir(temp.path())
                .args(args)
                .status()
                .await?;
            assert!(status.success());
        }
        let catalog = json!({
            "github":[{"slug":"allowed","repositories":["Example/right"]},{"slug":"other","repositories":["Example/wrong"]}],
            "slack":[{"slug":"team","teamName":"Product Team"}],
            "discord":[{"slug":"chat","guildName":"Caf\u{00e9} Chat"}],
        });
        let selected = choices(&catalog, temp.path()).await?;
        assert_eq!(
            selected
                .iter()
                .map(|item| (item.source, item.connection.as_str(), item.repo.as_deref()))
                .collect::<Vec<_>>(),
            [
                (
                    "github.issue_comment_created",
                    "allowed",
                    Some("Example/right")
                ),
                ("slack.mention", "team", None),
                ("discord.mention", "chat", None),
            ]
        );
        assert_eq!(selected[2].label, "Discord - Caf\u{00e9} Chat");
        assert!(
            choices(&json!({"github":[],"slack":[],"discord":[]}), temp.path())
                .await?
                .is_empty()
        );
        let mut bad = catalog;
        bad["slack"][0]["teamName"] = json!("Fake\u{001b}[2J");
        assert!(choices(&bad, temp.path()).await.is_err());
        Ok(())
    }
}
