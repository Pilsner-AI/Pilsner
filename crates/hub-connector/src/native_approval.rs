use anyhow::{Context, Result, ensure};
use pilsner_domain::native_approval::{Adapter, select};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
};

#[derive(Default)]
pub(super) struct Grants(BTreeMap<String, Vec<Map<String, Value>>>);

impl Grants {
    pub(super) fn read(path: &Path, providers: &BTreeSet<String>) -> Result<Self> {
        ensure!(
            path.symlink_metadata()?.is_file(),
            "native approval grants must be a regular file"
        );
        let file = std::fs::File::open(path).context("cannot read native approval grants")?;
        ensure!(
            file.metadata()?.is_file(),
            "native approval grants must be a regular file"
        );
        let mut bytes = Vec::new();
        file.take(65_537).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 65_536,
            "native approval grants exceed 64 KiB"
        );
        let grants: BTreeMap<String, Vec<Map<String, Value>>> = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid native approval grants"))?;
        ensure!(
            grants.len() <= 32
                && grants.iter().all(|(provider, sets)| {
                    providers.contains(provider)
                        && (1..=16).contains(&sets.len())
                        && sets.iter().all(|set| {
                            select(set).is_ok_and(|parsed| {
                                parsed.is_some_and(|(_, parsed)| &parsed == set)
                            })
                        })
                }),
            "native approval grants must name an allowed provider and exact supported settings"
        );
        Ok(Self(grants))
    }

    pub(super) fn permits(&self, provider: &str, options: &Map<String, Value>) -> bool {
        self.0
            .get(provider)
            .is_some_and(|sets| sets.contains(options))
    }

    pub(super) fn advertised<'a>(
        &'a self,
        provider: &str,
        adapter: Adapter,
    ) -> Vec<&'a Map<String, Value>> {
        self.0
            .get(provider)
            .into_iter()
            .flatten()
            .filter(|set| {
                select(*set).is_ok_and(|parsed| parsed.is_some_and(|(family, _)| family == adapter))
            })
            .collect()
    }
}
