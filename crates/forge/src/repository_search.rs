use crate::{
    ForgeClient,
    command::{Output, run},
    strings,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt, io::ErrorKind, path::Path};
use tokio::time::{Instant, timeout_at};

const MAX_QUERY: usize = 512;
const MAX_RESULTS: usize = 50;
const LIST_FIELDS: &str = "id,name,nameWithOwner,description,isPrivate,updatedAt,sshUrl,url";
const SEARCH_FIELDS: &str = "id,name,fullName,description,isPrivate,updatedAt,url";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepositorySearchError {
    Disabled,
    Missing,
    Unauthenticated,
    Failed,
    Invalid,
}

impl fmt::Display for RepositorySearchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Disabled => "Forge network access is disabled",
            Self::Missing => "Configured GitHub CLI is unavailable",
            Self::Unauthenticated => "Sign in to the configured GitHub CLI",
            Self::Failed => "Could not read GitHub repositories",
            Self::Invalid => "Invalid GitHub repository search",
        })
    }
}

impl std::error::Error for RepositorySearchError {}

type Result<T> = std::result::Result<T, RepositorySearchError>;

pub(crate) async fn search(
    client: &ForgeClient,
    cwd: &Path,
    query: &str,
    limit: usize,
) -> Result<Vec<Value>> {
    let gh = client
        .tools
        .gh
        .as_deref()
        .ok_or(RepositorySearchError::Missing)?;
    if !safe_text(query, MAX_QUERY) || !(1..=MAX_RESULTS).contains(&limit) || !cwd.is_absolute() {
        return Err(RepositorySearchError::Invalid);
    }
    let query = query.trim();
    let mut env = client.tools.env.clone();
    // Repository selection is specific to public GitHub, not the current checkout.
    env.insert("GH_HOST".into(), "github.com".into());
    env.remove("GH_REPO");
    let deadline = Instant::now() + client.timeout;
    let command = |args: Vec<String>| {
        let env = &env;
        async move {
            run(
                gh,
                cwd,
                env,
                &args,
                None,
                deadline.saturating_duration_since(Instant::now()),
            )
            .await
            .map_err(command_error)
        }
    };
    timeout_at(deadline, async {
        let config = async {
            let output = command(strings([
                "config",
                "get",
                "git_protocol",
                "--host",
                "github.com",
            ]))
            .await?;
            Ok(output.status.success()
                && std::str::from_utf8(&output.stdout)
                    .is_ok_and(|value| value.trim().eq_ignore_ascii_case("ssh")))
        };
        let limit_arg = limit.to_string();
        let search = async {
            let args = if query.is_empty() {
                strings(["repo", "list", "--json", LIST_FIELDS, "--limit", &limit_arg])
            } else {
                search_args(query, &limit_arg, false)
            };
            rows(checked(command(args).await?)?.as_slice(), limit)
        };
        let private = async {
            if query.is_empty() || has_visibility(query) {
                return Ok(Vec::new());
            }
            rows(
                checked(command(search_args(query, &limit_arg, true)).await?)?.as_slice(),
                limit,
            )
        };
        let (results, private, ssh) = tokio::try_join!(search, private, config)?;
        Ok(rank(results, private, limit, ssh, query.is_empty()))
    })
    .await
    .map_err(|_| RepositorySearchError::Failed)?
}

fn search_args(query: &str, limit: &str, private: bool) -> Vec<String> {
    let mut args = strings(["search", "repos", "--json", SEARCH_FIELDS, "--limit", limit]);
    if private {
        args.push("--visibility=private".into());
    } else {
        args.extend(strings(["--sort", "updated", "--order", "desc"]));
    }
    args.extend(strings(["--", query]));
    args
}

fn has_visibility(query: &str) -> bool {
    query.split_whitespace().any(|word| {
        let word = word.strip_prefix('-').unwrap_or(word);
        ["is:public", "is:private", "is:internal"]
            .iter()
            .any(|term| word.eq_ignore_ascii_case(term))
    })
}

fn command_error(error: anyhow::Error) -> RepositorySearchError {
    if error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == ErrorKind::NotFound)
    {
        RepositorySearchError::Missing
    } else {
        RepositorySearchError::Failed
    }
}

fn checked(output: Output) -> Result<Vec<u8>> {
    if output.status.success() {
        return Ok(output.stdout);
    }
    let auth_failure = |data: &[u8]| {
        let detail = String::from_utf8_lossy(data).to_ascii_lowercase();
        [
            "gh auth login",
            "not logged into",
            "not authenticated",
            "authentication failed",
            "authentication required",
            "bad credentials",
            "invalid token",
            "http 401",
            "401 unauthorized",
        ]
        .iter()
        .any(|phrase| detail.contains(phrase))
    };
    if output.status.code() == Some(4)
        || auth_failure(&output.stderr)
        || auth_failure(&output.stdout)
    {
        Err(RepositorySearchError::Unauthenticated)
    } else {
        Err(RepositorySearchError::Failed)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Id {
    Text(String),
    Number(u64),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: Id,
    name: String,
    #[serde(alias = "fullName")]
    name_with_owner: String,
    description: Option<String>,
    is_private: bool,
    updated_at: String,
}

struct Repository {
    id: String,
    name: String,
    full_name: String,
    description: Option<String>,
    private: bool,
    updated_at: String,
}

impl Repository {
    fn from_row(row: Row) -> Option<Self> {
        let id = match row.id {
            Id::Text(id) => id.trim().to_owned(),
            Id::Number(id) if id > 0 => id.to_string(),
            Id::Number(_) => return None,
        };
        let full_name = row.name_with_owner.trim();
        let name = row.name.trim();
        let (owner, repo) = full_name.split_once('/')?;
        if !valid_owner(owner)
            || !valid_name(repo)
            || !valid_name(name)
            || !name.eq_ignore_ascii_case(repo)
            || id.is_empty()
            || !safe_text(&id, 128)
            || !safe_text(&row.updated_at, 64)
            || !row
                .description
                .as_ref()
                .is_none_or(|value| safe_text(value, 4096))
        {
            return None;
        }
        Some(Self {
            id,
            name: name.to_owned(),
            full_name: full_name.to_owned(),
            description: row.description,
            private: row.is_private,
            updated_at: row.updated_at,
        })
    }

    fn value(self, ssh: bool) -> Value {
        let clone_url = if ssh {
            format!("git@github.com:{}.git", self.full_name)
        } else {
            format!("https://github.com/{}", self.full_name)
        };
        json!({
            "id": self.id,
            "name": self.name,
            "nameWithOwner": self.full_name,
            "description": self.description,
            "visibility": if self.private { "private" } else { "public" },
            "updatedAt": self.updated_at,
            "cloneUrl": clone_url,
        })
    }
}

fn rows(stdout: &[u8], limit: usize) -> Result<Vec<Repository>> {
    if stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    let rows: Vec<Row> =
        serde_json::from_slice(stdout).map_err(|_| RepositorySearchError::Failed)?;
    if rows.len() > limit {
        return Err(RepositorySearchError::Failed);
    }
    rows.into_iter()
        .map(|row| Repository::from_row(row).ok_or(RepositorySearchError::Failed))
        .collect()
}

fn rank(
    general: Vec<Repository>,
    mut private: Vec<Repository>,
    limit: usize,
    ssh: bool,
    listing: bool,
) -> Vec<Value> {
    if listing {
        return general.into_iter().map(|repo| repo.value(ssh)).collect();
    }
    // Match the picker: keep the first position for an ID, with the latest row's metadata.
    let mut positions = BTreeMap::<String, usize>::new();
    let mut ranked = Vec::new();
    let mut public = Vec::new();
    for repo in general {
        if repo.private {
            private.push(repo);
        } else {
            public.push(repo);
        }
    }
    for repo in private.into_iter().chain(public) {
        if let Some(&position) = positions.get(&repo.id) {
            ranked[position] = repo;
        } else {
            positions.insert(repo.id.clone(), ranked.len());
            ranked.push(repo);
        }
    }
    ranked
        .into_iter()
        .take(limit)
        .map(|repo| repo.value(ssh))
        .collect()
}

fn valid_owner(owner: &str) -> bool {
    (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn valid_name(name: &str) -> bool {
    (1..=100).contains(&name.len())
        && !name.ends_with('.')
        && !name.eq_ignore_ascii_case(".git")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

fn safe_text(text: &str, max: usize) -> bool {
    text.len() <= max
        && !text.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: Value, full_name: &str, private: bool) -> Value {
        json!({
            "id": id,
            "name": full_name.split('/').next_back().unwrap(),
            "fullName": full_name,
            "description": null,
            "isPrivate": private,
            "updatedAt": "2026-07-14T08:00:00Z",
            "url": "https://unexpected.example/secret",
            "sshUrl": "ssh://unexpected.example/secret",
        })
    }

    fn parse(value: Value) -> Result<Vec<Repository>> {
        rows(&serde_json::to_vec(&value).unwrap(), 50)
    }

    #[test]
    fn ranks_private_matches_first_and_rebuilds_clone_urls() {
        let general = parse(json!([
            row(json!(3), "public/repo", false),
            row(json!(2), "octo/editor", true),
            row(json!(4), "public/other", false)
        ]))
        .unwrap();
        let private = parse(json!([
            row(json!(" R_recent "), " octo/recent ", true),
            row(json!(2), "octo/editor", true),
        ]))
        .unwrap();
        let result = rank(general, private, 3, true, false);
        assert_eq!(
            result
                .iter()
                .map(|item| item["nameWithOwner"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["octo/recent", "octo/editor", "public/repo"],
        );
        assert_eq!(result[0]["id"], "R_recent");
        assert_eq!(result[1]["id"], "2");
        assert_eq!(result[1]["cloneUrl"], "git@github.com:octo/editor.git");
        assert_eq!(result[1]["visibility"], "private");
        assert_eq!(result[2]["visibility"], "public");

        let result = rank(
            parse(json!([row(json!(3), "public/repo", false)])).unwrap(),
            vec![],
            1,
            false,
            true,
        );
        assert_eq!(result[0]["cloneUrl"], "https://github.com/public/repo");
    }

    #[test]
    fn checks_bounds_and_escapes_positional_queries() {
        let args = search_args("--hostname=unexpected.example", "5", true);
        assert_eq!(
            &args[args.len() - 2..],
            ["--", "--hostname=unexpected.example"]
        );
        assert!(has_visibility("editor -IS:private"));
        assert!(!has_visibility("editor is:private-example"));
        assert!(!safe_text("x\nis:private", MAX_QUERY));
        assert!(!safe_text(&"a".repeat(MAX_QUERY + 1), MAX_QUERY));

        assert!(parse(json!([row(json!(1), "github.com/octo/repo", false)])).is_err());
        assert!(parse(json!([row(json!(1), "octo/..", false)])).is_err());
        let mut malformed = row(json!(1), "octo/repo", false);
        malformed["description"] = json!("bad \u{001b} description");
        assert!(parse(json!([malformed])).is_err());
        assert!(rows(b"[]", 0).unwrap().is_empty());
        assert!(
            rows(
                &serde_json::to_vec(&json!([row(json!(1), "octo/repo", false)])).unwrap(),
                0
            )
            .is_err()
        );
    }
}
