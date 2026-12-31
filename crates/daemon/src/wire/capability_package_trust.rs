use super::{Host, RequestCapabilities, capability_worker};
use crate::access::Principal;
use anyhow::{Result, ensure};
use pilsner_domain::capability_package::{CapabilityPackageManifest, PackageTrust};
use pilsner_storage::Store;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    #[serde(rename = "type")]
    _kind: String,
    #[serde(rename = "requestId")]
    _request_id: String,
    workspace_id: Option<String>,
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Operation {
    List,
    Trust { signer: String, public_key: String },
    Revoke { signer: String, public_key: String },
}

pub(super) async fn signers(
    host: &Host,
    principal: &Principal,
    capabilities: RequestCapabilities,
    kind: &str,
    value: &Value,
) -> Result<Value> {
    principal.check(host.policy.as_ref(), kind, value)?;
    ensure!(
        capability_worker::owner(principal, capabilities),
        "package signer changes require the local host owner"
    );
    let request: Request = serde_json::from_value(value.clone())?;
    host.db
        .call(move |db| {
            let workspace = request.workspace_id.as_deref();
            if let Some(id) = workspace {
                ensure!(!db.workspace(id)?.archived, "workspace is archived");
            }
            match request.operation {
                Operation::List => {}
                Operation::Trust { signer, public_key } => {
                    db.trust_capability_package_signer(workspace, &signer, &public_key)?;
                }
                Operation::Revoke { signer, public_key } => {
                    db.revoke_capability_package_signer(workspace, &signer, &public_key)?;
                }
            }
            Ok(json!({"signers": db.capability_package_signers(workspace)?}))
        })
        .await
}

pub(super) fn present(db: &Store, package: CapabilityPackageManifest) -> Result<Value> {
    let signed = package.trust == PackageTrust::Signed;
    let mut value = serde_json::to_value(&package)?;
    if signed {
        let verified = db.capability_package_signature_verified(&package)?;
        value["signatureStatus"] = json!(if verified { "verified" } else { "unverified" });
        if !verified {
            value["enabled"] = json!(false);
        }
    }
    Ok(value)
}
