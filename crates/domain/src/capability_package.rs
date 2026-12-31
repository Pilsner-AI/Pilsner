use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageTrust {
    Explicit,
    Signed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageScope {
    Workspace,
    Organization,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapabilityPackageManifest {
    pub id: String,
    pub version: String,
    pub description: String,
    pub trust: PackageTrust,
    pub scope: PackageScope,
    pub workspace_id: Option<String>,
    pub capabilities: Vec<String>,
    pub digest: String,
    pub enabled: bool,
    pub installed_at: String,
    /// Lowercase hex signature over the canonical manifest payload. An
    /// explicit package intentionally leaves this unset; signed packages must
    /// carry both this value and the stable signer identity.
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub signer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspacePackageInventoryEntry {
    pub id: String,
    pub version: String,
    pub enabled: bool,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityPackageSigner {
    pub signer: String,
    pub public_key: String,
}

pub fn valid_signer_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// The resolved, reproducible package set for one workspace. A lock entry
/// stores the digest as well as the version so an enabled package cannot be
/// silently replaced in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityPackageLockEntry {
    pub package_id: String,
    pub version: String,
    pub scope: PackageScope,
    pub workspace_id: Option<String>,
    pub digest: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityPackageLock {
    pub workspace_id: String,
    pub revision: i64,
    pub locked_at: String,
    pub packages: Vec<CapabilityPackageLockEntry>,
}

impl CapabilityPackageLock {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.workspace_id.trim().is_empty(),
            "workspace is required"
        );
        anyhow::ensure!(self.revision > 0, "lock revision must be positive");
        let mut ids = std::collections::BTreeSet::new();
        for package in &self.packages {
            anyhow::ensure!(
                !package.package_id.trim().is_empty() && ids.insert(package.package_id.as_str()),
                "lock contains duplicate package IDs"
            );
            anyhow::ensure!(
                !package.version.trim().is_empty(),
                "locked package version is required"
            );
            anyhow::ensure!(
                package.scope != PackageScope::Workspace
                    || package.workspace_id.as_deref() == Some(self.workspace_id.as_str()),
                "workspace package lock entry belongs to another workspace"
            );
            anyhow::ensure!(
                package.scope != PackageScope::Organization || package.workspace_id.is_none(),
                "organization package lock entries cannot be bound to a workspace"
            );
            anyhow::ensure!(
                !package.digest.trim().is_empty() && package.digest.len() <= 128,
                "invalid locked package digest"
            );
            anyhow::ensure!(
                !package.source.trim().is_empty()
                    && package.source.len() <= 512
                    && package.source.bytes().all(|byte| !byte.is_ascii_control()),
                "invalid locked package source"
            );
        }
        Ok(())
    }
}

impl CapabilityPackageManifest {
    /// Stable bytes signed by package publishers. Signature and signer are
    /// deliberately excluded so the same payload is verified on every host.
    pub fn signing_payload(&self) -> anyhow::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            &self.id,
            &self.version,
            &self.description,
            &self.trust,
            &self.scope,
            &self.workspace_id,
            &self.capabilities,
            &self.digest,
        ))?)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.id.len() >= 3
                && self.id.len() <= 128
                && self
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "invalid capability package ID"
        );
        anyhow::ensure!(
            !self.version.trim().is_empty() && self.version.len() <= 64,
            "invalid capability package version"
        );
        anyhow::ensure!(
            self.description.len() <= 2_000,
            "capability package description is too long"
        );
        anyhow::ensure!(
            !self.digest.is_empty() && self.digest.len() <= 128,
            "capability package digest is required"
        );
        if self.trust == PackageTrust::Signed {
            anyhow::ensure!(
                self.signature
                    .as_deref()
                    .is_some_and(|value| value.len() == 128
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
                "signed capability packages require a signature"
            );
            anyhow::ensure!(
                self.signer.as_deref().is_some_and(valid_signer_id),
                "signed capability packages require a signer"
            );
        } else {
            anyhow::ensure!(
                self.signature.is_none() && self.signer.is_none(),
                "explicit capability packages cannot carry signature claims"
            );
        }
        anyhow::ensure!(
            self.scope != PackageScope::Workspace
                || self
                    .workspace_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty()),
            "workspace packages require a workspace ID"
        );
        anyhow::ensure!(
            self.scope != PackageScope::Organization || self.workspace_id.is_none(),
            "organization packages cannot be bound to a workspace"
        );
        anyhow::ensure!(
            !self.capabilities.is_empty() && self.capabilities.len() <= 64,
            "capability package must declare capabilities"
        );
        anyhow::ensure!(
            self.capabilities.iter().all(|cap| !cap.is_empty()
                && cap.len() <= 128
                && cap.bytes().all(|b| b.is_ascii_alphanumeric()
                    || b == b'.'
                    || b == b':'
                    || b == b'-'
                    || b == b'_')),
            "invalid capability declaration"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_declared_capabilities() {
        let mut package = CapabilityPackageManifest {
            id: "rust-worker".into(),
            version: "1.0.0".into(),
            description: "Worker".into(),
            trust: PackageTrust::Explicit,
            scope: PackageScope::Workspace,
            workspace_id: Some("workspace".into()),
            capabilities: vec!["filesystem:read".into()],
            digest: "sha256:abc".into(),
            enabled: true,
            installed_at: "now".into(),
            signature: None,
            signer: None,
        };
        assert!(package.validate().is_ok());
        package.id = "../unsafe".into();
        assert!(package.validate().is_err());
    }
}
