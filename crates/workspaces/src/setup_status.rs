//! Compare the setup commands in an editor snapshot with the committed configuration.
use crate::config::ConfigFile;
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const LIMIT: usize = 256 * 1024;
const BUDGET: Duration = Duration::from_secs(3);

/// Return whether the ordered setup commands differ from Git HEAD, or None
/// when the snapshot or committed configuration cannot be interpreted.
pub async fn has_uncommitted_setup_changes(
    root: &Path,
    current_config: Option<&Value>,
) -> Option<bool> {
    let current = commands(current_config)?;
    timeout(BUDGET, async {
        let committed = committed(root).await?;
        Some(current != commands(committed.as_ref())?)
    })
    .await
    .ok()
    .flatten()
}

fn commands(config: Option<&Value>) -> Option<Vec<&str>> {
    let Some(config) = config else {
        return Some(Vec::new());
    };
    crate::config_edit::validate(config).ok()?;
    let Some(worktree) = config.as_object()?.get("worktree") else {
        return Some(Vec::new());
    };
    let Some(setup) = worktree.as_object()?.get("setup") else {
        return Some(Vec::new());
    };
    let mut commands = match setup {
        Value::String(command) => vec![command.as_str()],
        Value::Array(commands) => commands
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    // Paseo ignores empty entries but preserves the remaining text and order.
    commands.retain(|command| !command.trim().is_empty());
    Some(commands)
}

async fn committed(root: &Path) -> Option<Option<Value>> {
    let head = git(root, &["rev-parse", "--verify", "HEAD^{commit}"], 128).await?;
    let head = std::str::from_utf8(&head).ok()?.trim();
    if !oid(head) {
        return None;
    }
    let names = [ConfigFile::Pilsner.filename(), ConfigFile::Paseo.filename()];
    let listing = git(
        root,
        &["ls-tree", "-z", head, "--", names[0], names[1]],
        1024,
    )
    .await?;
    let mut entries = [None; 2];
    let records = if listing.is_empty() {
        &listing[..]
    } else {
        listing.strip_suffix(&[0])?
    };
    for entry in records
        .split(|b| *b == 0)
        .filter(|record| !record.is_empty())
    {
        let (header, name) = std::str::from_utf8(entry).ok()?.split_once('\t')?;
        let index = names.iter().position(|candidate| *candidate == name)?;
        if entries[index].replace(header).is_some() {
            return None;
        }
    }
    let Some(header) = entries.into_iter().flatten().next() else {
        return Some(None);
    };
    let [mode, kind, object] = header.split(' ').collect::<Vec<_>>().try_into().ok()?;
    if !matches!(mode, "100644" | "100755") || kind != "blob" || !oid(object) {
        return None;
    }
    let size = git(root, &["cat-file", "-s", object], 32).await?;
    let size = std::str::from_utf8(&size)
        .ok()?
        .trim()
        .parse::<usize>()
        .ok()?;
    if size > LIMIT {
        return None;
    }
    // Read the raw Git object. No filters, text conversion, or checkout.
    let bytes = git(root, &["cat-file", "blob", object], size).await?;
    if bytes.len() != size {
        return None;
    }
    Some(Some(serde_json::from_slice(&bytes).ok()?))
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn git(root: &Path, args: &[&str], limit: usize) -> Option<Vec<u8>> {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut child = command
        .args([
            "--no-pager",
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ])
        .arg("-c")
        .arg(format!("core.hooksPath={null}"))
        .args(args)
        .current_dir(root)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut data = Vec::new();
    child
        .stdout
        .take()?
        .take((limit + 1) as u64)
        .read_to_end(&mut data)
        .await
        .ok()?;
    (data.len() <= limit && child.wait().await.ok()?.success()).then_some(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::TempDir;

    struct Repository(TempDir);

    impl Repository {
        async fn new() -> anyhow::Result<Self> {
            let repo = Self(tempfile::tempdir()?);
            repo.run(&["init", "-q", "-b", "main"]).await?;
            Ok(repo)
        }

        fn path(&self) -> &Path {
            self.0.path()
        }

        async fn run(&self, command: &[&str]) -> anyhow::Result<()> {
            anyhow::ensure!(
                git(self.path(), command, 1024).await.is_some(),
                "fixture Git failed: {command:?}"
            );
            Ok(())
        }

        async fn commit(&self, files: &[&str]) -> anyhow::Result<()> {
            self.run(&[&["add", "--"][..], files].concat()).await?;
            self.run(&[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "fixture",
            ])
            .await
        }

        async fn status(&self, current: Option<Value>) -> Option<bool> {
            has_uncommitted_setup_changes(self.path(), current.as_ref()).await
        }
    }

    #[tokio::test]
    async fn compares_normalized_setup_only_with_native_precedence() -> anyhow::Result<()> {
        let repo = Repository::new().await?;
        assert_eq!(repo.status(None).await, None);
        fs::write(repo.path().join("seed"), "")?;
        repo.commit(&["seed"]).await?;
        assert_eq!(repo.status(None).await, Some(false));
        assert_eq!(
            repo.status(Some(json!({"worktree":{"setup":"echo setup"}})))
                .await,
            Some(true)
        );

        fs::write(
            repo.path().join("paseo.json"),
            br#"{"worktree":{"setup":"echo legacy"}}"#,
        )?;
        repo.commit(&["paseo.json"]).await?;
        assert_eq!(
            repo.status(Some(
                json!({"worktree":{"setup":[" ","echo legacy",""],"teardown":"different"}})
            ))
            .await,
            Some(false)
        );
        assert_eq!(repo.status(None).await, Some(true));

        fs::write(
            repo.path().join("pilsner.json"),
            br#"{"worktree":{"setup":["one","two"]}}"#,
        )?;
        repo.commit(&["pilsner.json"]).await?;
        assert_eq!(
            repo.status(Some(
                json!({"worktree":{"setup":["one","two"]},"future":true})
            ))
            .await,
            Some(false)
        );
        assert_eq!(
            repo.status(Some(json!({"worktree":{"setup":["two","one"]}})))
                .await,
            Some(true)
        );
        assert_eq!(
            repo.status(Some(json!({"worktree":{"setup":["one ","two"]}})))
                .await,
            Some(true)
        );
        Ok(())
    }

    #[tokio::test]
    async fn refuses_invalid_or_oversized_preferred_head_without_fallback() -> anyhow::Result<()> {
        let repo = Repository::new().await?;
        fs::write(repo.path().join("paseo.json"), "{}")?;
        repo.commit(&["paseo.json"]).await?;
        for content in [
            b"[".to_vec(),
            br#"{"worktree":{"setup":[1]}}"#.to_vec(),
            br#"{"scripts":{"bad":9}}"#.to_vec(),
            [b"{}".as_slice(), &vec![b' '; LIMIT]].concat(),
        ] {
            fs::write(repo.path().join("pilsner.json"), content)?;
            repo.commit(&["pilsner.json"]).await?;
            assert_eq!(repo.status(None).await, None);
        }
        fs::write(repo.path().join(".git/HEAD"), "not an object")?;
        assert_eq!(repo.status(None).await, None);
        let missing = tempfile::tempdir()?;
        assert_eq!(
            has_uncommitted_setup_changes(missing.path(), None).await,
            None
        );
        Ok(())
    }

    #[tokio::test]
    async fn reads_raw_nested_blobs_without_filters_or_helpers() -> anyhow::Result<()> {
        let repo = Repository::new().await?;
        let nested = repo.path().join("nested");
        fs::create_dir(&nested)?;
        fs::write(
            repo.path().join("pilsner.json"),
            br#"{"worktree":{"setup":"outer"}}"#,
        )?;
        fs::write(
            nested.join("paseo.json"),
            br#"{"worktree":{"setup":"nested"}}"#,
        )?;
        repo.commit(&["pilsner.json", "nested/paseo.json"]).await?;
        fs::write(repo.path().join(".gitattributes"), "*.json diff=fixture\n")?;
        repo.run(&["config", "diff.fixture.textconv", "touch ran-filter"])
            .await?;
        repo.run(&["config", "core.fsmonitor", "touch ran-monitor"])
            .await?;
        assert_eq!(
            has_uncommitted_setup_changes(&nested, Some(&json!({"worktree":{"setup":"nested"}})))
                .await,
            Some(false)
        );
        assert!(!repo.path().join("ran-filter").exists());
        assert!(!repo.path().join("ran-monitor").exists());
        Ok(())
    }
}
