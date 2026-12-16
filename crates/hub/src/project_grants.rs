//! Operator-owned project grants. A submitted bundle never supplies authority.
use crate::model::{valid_slug, valid_workspace};
use anyhow::{Context, Result, ensure};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, Visitor},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    marker::PhantomData,
    path::Path,
    sync::Arc,
};
use uuid::Uuid;

const MAX_FILE: u64 = 256 * 1024;
const MAX_PROJECTS: usize = 128;
pub(crate) const MAX_ENVIRONMENTS: usize = 16;

#[derive(Clone, Default)]
pub struct ProjectGrants(Arc<BTreeMap<(String, String), Project>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    projects: Vec<Project>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Project {
    organization: String,
    project_slug: String,
    name: Option<String>,
    #[serde(deserialize_with = "bounded_aliases")]
    pub(crate) environments: BTreeMap<String, Environment>,
}

#[derive(Serialize)]
pub(crate) struct ProjectSummary<'a> {
    id: Uuid,
    name: &'a str,
    slug: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Environment {
    pub(crate) daemon: String,
    pub(crate) cwd: String,
    pub(crate) workspace_id: Option<String>,
    pub(crate) providers: BTreeSet<String>,
}

impl ProjectGrants {
    /// Load an immutable allowlist at startup from an operator-selected file.
    pub fn open(path: &Path) -> Result<Self> {
        ensure!(
            path.is_absolute(),
            "Project grants file path must be absolute"
        );
        ensure!(
            std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE),
            "Project grants file must be a regular JSON file up to 256 KiB"
        );
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_FILE,
            "Project grants file is too large"
        );
        let input: Manifest =
            serde_json::from_slice(&bytes).context("Invalid project grants JSON")?;
        ensure!(
            input.version == 1 && input.projects.len() <= MAX_PROJECTS,
            "Unsupported project grants version or size"
        );
        let mut projects = BTreeMap::new();
        for p in input.projects {
            ensure!(
                valid_slug(&p.organization) && valid_slug(&p.project_slug),
                "Invalid organization or project slug in project grants"
            );
            if let Some(name) = &p.name {
                ensure!(
                    !name.is_empty()
                        && name.len() <= 200
                        && name.trim() == name
                        && !name.chars().any(char::is_control),
                    "Invalid project name in project grants"
                );
            }
            ensure!(
                (1..=MAX_ENVIRONMENTS).contains(&p.environments.len())
                    && p.environments.iter().all(|(name, e)| {
                        valid_slug(name)
                            && valid_slug(&e.daemon)
                            && valid_cwd(&e.cwd)
                            && e.workspace_id
                                .as_deref()
                                .is_none_or(|id| valid_workspace(id) && id == id.trim())
                            && (1..=16).contains(&e.providers.len())
                            && e.providers.iter().all(|id| valid_slug(id))
                    }),
                "Invalid environment or provider grant"
            );
            let key = (p.organization.clone(), p.project_slug.clone());
            ensure!(projects.insert(key, p).is_none(), "Duplicate project grant");
        }
        Ok(Self(Arc::new(projects)))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn summaries(&self, org: &str) -> Vec<ProjectSummary<'_>> {
        let mut projects: Vec<_> = self
            .0
            .values()
            .filter(|p| p.organization == org)
            .map(|p| {
                // Operators can change the display name or a binding without changing identity.
                let mut digest = Sha256::new();
                digest.update(b"pilsner.hub.project.v1\0");
                digest.update(org.as_bytes());
                digest.update(b"\0");
                digest.update(p.project_slug.as_bytes());
                let mut bytes = [0; 16];
                bytes.copy_from_slice(&digest.finalize()[..16]);
                ProjectSummary {
                    id: uuid::Builder::from_custom_bytes(bytes).into_uuid(),
                    name: p.name.as_deref().unwrap_or(&p.project_slug),
                    slug: &p.project_slug,
                }
            })
            .collect();
        projects.sort_unstable_by_key(|p| (p.name, p.id));
        projects
    }

    pub(crate) fn get(&self, org: &str, project: &str) -> Option<&Project> {
        self.0.get(&(org.to_owned(), project.to_owned()))
    }
}

pub(crate) fn valid_cwd(s: &str) -> bool {
    valid_workspace(s)
        && s.strip_prefix('/').is_some_and(|tail| {
            tail.split('/')
                .all(|part| !matches!(part, "" | "." | "..") && !part.contains('\\'))
        })
}

pub(crate) fn bounded_aliases<'de, D, T>(input: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    bounded_names::<D, T, MAX_ENVIRONMENTS>(input)
}

pub(crate) fn bounded_names<'de, D, T, const LIMIT: usize>(
    input: D,
) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Aliases<T, const LIMIT: usize>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const LIMIT: usize> Visitor<'de> for Aliases<T, LIMIT> {
        type Value = BTreeMap<String, T>;

        fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            out.write_str("a bounded mapping of unique names")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut result = BTreeMap::new();
            while let Some(name) = map.next_key::<String>()? {
                if result.len() >= LIMIT || !valid_slug(&name) || result.contains_key(&name) {
                    return Err(de::Error::custom("Invalid, duplicate or excessive aliases"));
                }
                result.insert(name, map.next_value()?);
            }
            Ok(result)
        }
    }
    input.deserialize_any(Aliases::<T, LIMIT>(PhantomData))
}
