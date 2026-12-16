//! Operator-supplied metadata for integrations already configured at startup.
use crate::{http::GitHubIngress, ingress::NativeIngress, model::valid_slug};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::Path,
    sync::Arc,
};

const MAX_FILE: u64 = 256 * 1024;
const MAX_CONNECTIONS: usize = 128;
const MAX_REPOSITORIES: usize = 512;

#[derive(Clone, Default)]
pub struct IntegrationCatalog(Arc<BTreeMap<(String, &'static str, String), Entry>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    connections: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(
    tag = "provider",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Entry {
    Github {
        organization: String,
        slug: String,
        account_login: String,
        account_type: String,
        repositories: Vec<String>,
    },
    Discord {
        organization: String,
        slug: String,
        guild_id: String,
        guild_name: String,
    },
    Slack {
        organization: String,
        slug: String,
        team_id: String,
        team_name: String,
    },
    Linear {
        organization: String,
        slug: String,
        organization_name: String,
    },
}

impl Entry {
    fn key(&self) -> (&str, &'static str, &str) {
        match self {
            Self::Github {
                organization, slug, ..
            } => (organization, "github", slug),
            Self::Discord {
                organization, slug, ..
            } => (organization, "discord", slug),
            Self::Slack {
                organization, slug, ..
            } => (organization, "slack", slug),
            Self::Linear {
                organization, slug, ..
            } => (organization, "linear", slug),
        }
    }

    fn validate(&mut self) -> bool {
        match self {
            Self::Github {
                account_login,
                account_type,
                repositories,
                ..
            } => {
                if !github_owner(account_login)
                    || !matches!(account_type.as_str(), "User" | "Organization")
                    || repositories.len() > MAX_REPOSITORIES
                    || !repositories.iter().all(|repo| {
                        repo.split_once('/').is_some_and(|(owner, name)| {
                            github_owner(owner)
                                && !matches!(name, "." | "..")
                                && identifier(name, 100, b"-_.")
                        })
                    })
                {
                    return false;
                }
                repositories.sort_unstable_by_key(|name| name.to_ascii_lowercase());
                !repositories
                    .windows(2)
                    .any(|pair| pair[0].eq_ignore_ascii_case(&pair[1]))
            }
            Self::Discord {
                guild_id,
                guild_name,
                ..
            } => {
                guild_id.bytes().all(|b| b.is_ascii_digit())
                    && guild_id.parse::<u64>().is_ok_and(|id| id > 0)
                    && display_name(guild_name)
            }
            Self::Slack {
                team_id, team_name, ..
            } => {
                team_id.len() <= 32
                    && team_id.starts_with('T')
                    && team_id.len() > 1
                    && team_id
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                    && display_name(team_name)
            }
            Self::Linear {
                organization_name, ..
            } => display_name(organization_name),
        }
    }

    fn value(&self, setup: bool) -> Option<Value> {
        Some(match self {
            Self::Github {
                slug,
                account_login,
                account_type,
                repositories,
                ..
            } => {
                json!({"slug":slug,"accountLogin":account_login,"accountType":account_type,"repositories":repositories})
            }
            Self::Discord {
                guild_id,
                guild_name,
                ..
            } if setup => json!({"guildId":guild_id,"guildName":guild_name}),
            Self::Discord {
                slug, guild_name, ..
            } => json!({"slug":slug,"guildName":guild_name}),
            Self::Slack {
                team_id, team_name, ..
            } if setup => json!({"teamId":team_id,"teamName":team_name}),
            Self::Slack {
                slug, team_name, ..
            } => json!({"slug":slug,"teamName":team_name}),
            Self::Linear { .. } if setup => return None,
            Self::Linear {
                slug,
                organization_name,
                ..
            } => json!({"slug":slug,"organizationName":organization_name}),
        })
    }
}

fn display_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s == s.trim() && !s.chars().any(char::is_control)
}

fn identifier(s: &str, max: usize, punctuation: &[u8]) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || punctuation.contains(&b))
}

fn github_owner(s: &str) -> bool {
    identifier(s, 39, b"-") && !s.starts_with('-') && !s.ends_with('-')
}

impl IntegrationCatalog {
    pub fn open(
        path: &Path,
        github: Option<&GitHubIngress>,
        native: &NativeIngress,
    ) -> Result<Self> {
        let before = fs::symlink_metadata(path).context("Read integration catalog metadata")?;
        ensure!(
            before.is_file() && before.len() <= MAX_FILE,
            "Integration catalog must be a regular JSON file up to 256 KiB"
        );
        let file = File::open(path).context("Open integration catalog")?;
        let opened = file.metadata()?;
        ensure!(
            opened.is_file(),
            "Integration catalog must be a regular file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                (before.dev(), before.ino()) == (opened.dev(), opened.ino()),
                "Integration catalog changed while opening"
            );
        }
        let mut bytes = Vec::new();
        file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_FILE,
            "Integration catalog exceeds 256 KiB"
        );
        // Do not surface parser diagnostics: a bad field or value may contain a credential.
        let input: Manifest = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("Invalid integration catalog JSON or fields"))?;
        ensure!(
            input.version == 1 && input.connections.len() <= MAX_CONNECTIONS,
            "Unsupported integration catalog version or size"
        );
        let mut entries = BTreeMap::new();
        for mut entry in input.connections {
            ensure!(entry.validate(), "Invalid integration catalog metadata");
            let (org, provider, slug) = entry.key();
            ensure!(
                valid_slug(org) && valid_slug(slug),
                "Invalid integration catalog binding"
            );
            let active = if provider == "github" {
                github.is_some_and(|ep| ep.org == org && ep.connection == slug)
            } else {
                native.has_connection(org, provider, slug)
            };
            ensure!(
                active,
                "Integration catalog entry does not match a configured ingress"
            );
            let key = (org.to_owned(), provider, slug.to_owned());
            ensure!(
                entries.insert(key, entry).is_none(),
                "Duplicate integration catalog binding"
            );
        }
        Ok(Self(Arc::new(entries)))
    }

    fn resources(&self, org: &str, setup: bool) -> Value {
        let mut resources = json!({"github":[],"discord":[],"slack":[]});
        if !setup {
            resources["linear"] = json!([]);
        }
        for ((owner, provider, _), entry) in self.0.range((org.to_owned(), "", String::new())..) {
            if owner != org {
                break;
            }
            if let Some(value) = entry.value(setup) {
                resources[provider]
                    .as_array_mut()
                    .expect("known provider")
                    .push(value);
            }
        }
        resources
    }

    pub fn configuration(&self, org: &str) -> Value {
        self.resources(org, false)
    }

    pub fn setup(&self, org: &str) -> Value {
        self.resources(org, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORG: &str = "fixture-org";

    fn github() -> GitHubIngress {
        GitHubIngress {
            org: ORG.into(),
            connection: "fixture".into(),
            secret: b"fixture-secret-not-public".to_vec(),
        }
    }

    fn entry() -> Value {
        json!({
            "organization": ORG, "provider": "github", "slug": "fixture",
            "accountLogin": "Example", "accountType": "Organization",
            "repositories": ["Example/Zebra", "Example/Alpha"]
        })
    }

    fn load(entries: Vec<Value>) -> Result<IntegrationCatalog> {
        let root = tempfile::tempdir()?;
        let manifest = root.path().join("integrations.json");
        fs::write(
            &manifest,
            json!({"version":1,"connections":entries}).to_string(),
        )?;
        IntegrationCatalog::open(&manifest, Some(&github()), &NativeIngress::default())
    }

    #[test]
    fn exposes_only_configured_metadata_in_the_owning_organization() -> Result<()> {
        let catalog = load(vec![entry()])?.clone();
        let github = json!([{
            "slug": "fixture", "accountLogin": "Example", "accountType": "Organization",
            "repositories": ["Example/Alpha", "Example/Zebra"]
        }]);
        assert_eq!(
            catalog.configuration(ORG),
            json!({
                "github": github, "discord": [], "slack": [], "linear": []
            })
        );
        assert_eq!(
            catalog.setup(ORG),
            json!({"github": github, "discord": [], "slack": []})
        );
        assert_eq!(
            catalog.configuration("foreign"),
            IntegrationCatalog::default().configuration(ORG)
        );
        assert_eq!(
            catalog.setup("foreign"),
            IntegrationCatalog::default().setup(ORG)
        );
        Ok(())
    }

    #[test]
    fn rejects_credentials_mismatched_bindings_and_duplicate_metadata() {
        for (name, value) in [
            ("token", json!("fixture-secret-not-public")),
            ("secret", json!("fixture-secret-not-public")),
            ("organization", json!("another-org")),
            ("slug", json!("unknown")),
            ("repositories", json!(["example/repo", "EXAMPLE/REPO"])),
            ("repositories", json!(["https://example.test/owner/repo"])),
        ] {
            let mut row = entry();
            row[name] = value;
            let Err(error) = load(vec![row]) else {
                panic!("accepted {name}")
            };
            assert!(!error.to_string().contains("fixture-secret-not-public"));
        }
        assert!(load(vec![entry(), entry()]).is_err());
        assert!(
            load(vec![json!({
                "organization": ORG, "provider": "slack", "slug": "fixture",
                "teamId": "T123456", "teamName": "Fixture team"
            })])
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_manifest_symlinks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let real = root.path().join("real");
        let link = root.path().join("link");
        fs::write(&real, r#"{"version":1,"connections":[]}"#)?;
        std::os::unix::fs::symlink(real, &link)?;
        assert!(IntegrationCatalog::open(&link, None, &NativeIngress::default()).is_err());
        Ok(())
    }

    #[test]
    fn setup_and_configuration_use_distinct_native_fields() -> Result<()> {
        for (raw, setup, config) in [
            (
                json!({"organization":ORG,"provider":"discord","slug":"chat","guildId":"123","guildName":"Chat"}),
                Some(json!({"guildId":"123","guildName":"Chat"})),
                json!({"slug":"chat","guildName":"Chat"}),
            ),
            (
                json!({"organization":ORG,"provider":"slack","slug":"team","teamId":"T123","teamName":"Team"}),
                Some(json!({"teamId":"T123","teamName":"Team"})),
                json!({"slug":"team","teamName":"Team"}),
            ),
            (
                json!({"organization":ORG,"provider":"linear","slug":"work","organizationName":"Work"}),
                None,
                json!({"slug":"work","organizationName":"Work"}),
            ),
        ] {
            let mut entry: Entry = serde_json::from_value(raw)?;
            assert!(entry.validate());
            assert_eq!(entry.value(true), setup);
            assert_eq!(entry.value(false), Some(config));
        }
        Ok(())
    }
}
