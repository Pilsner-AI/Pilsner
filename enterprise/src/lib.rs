#![forbid(unsafe_code)]

pub mod approval;
pub mod audit_delivery;
pub mod audit_hold;
pub mod audit_outbox;
pub mod audit_policy;
mod console;
pub mod enrollment;
pub mod fleet;
pub mod gate;
#[cfg(feature = "managed-hooks")]
pub mod hooks;
pub mod http;
pub mod identity;
pub mod license;
pub mod policy;
mod scim;
pub mod siem;
pub mod simulation;
#[cfg(feature = "sso")]
pub mod sso;
pub mod store;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use thiserror::Error;

const MAX_SIGNED_DOCUMENT_BYTES: usize = 256 * 1024;

#[derive(Debug, Error)]
pub enum LicenseError {
    #[error("invalid envelope or payload")]
    InvalidDocument,
    #[error("unknown or invalid signing key")]
    InvalidKey,
    #[error("invalid signature")]
    InvalidSignature,
    #[error("invalid signed terms: {0}")]
    InvalidTerms(&'static str),
}

#[derive(Clone)]
pub(crate) struct Trust(BTreeMap<String, VerifyingKey>);

impl Trust {
    pub(crate) fn new(keys: BTreeMap<String, [u8; 32]>) -> Result<Self, LicenseError> {
        if keys.is_empty() {
            return Err(LicenseError::InvalidKey);
        }
        keys.into_iter()
            .map(|(id, bytes)| {
                if !valid_id(&id) {
                    return Err(LicenseError::InvalidKey);
                }
                let key = VerifyingKey::from_bytes(&bytes).map_err(|_| LicenseError::InvalidKey)?;
                if key.is_weak() {
                    return Err(LicenseError::InvalidKey);
                }
                Ok((id, key))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub(crate) fn verify<T: DeserializeOwned>(
        &self,
        input: &str,
        domain: Domain,
    ) -> Result<T, LicenseError> {
        if input.len() > MAX_SIGNED_DOCUMENT_BYTES {
            return Err(LicenseError::InvalidDocument);
        }
        let envelope: Envelope =
            serde_json::from_str(input).map_err(|_| LicenseError::InvalidDocument)?;
        let key = self
            .0
            .get(&envelope.key_id)
            .ok_or(LicenseError::InvalidKey)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(&envelope.payload)
            .map_err(|_| LicenseError::InvalidDocument)?;
        let sig = URL_SAFE_NO_PAD
            .decode(&envelope.signature)
            .map_err(|_| LicenseError::InvalidSignature)?;
        let sig = Signature::from_slice(&sig).map_err(|_| LicenseError::InvalidSignature)?;
        key.verify_strict(&signing_message(domain, &envelope.key_id, &bytes)?, &sig)
            .map_err(|_| LicenseError::InvalidSignature)?;
        serde_json::from_slice(&bytes).map_err(|_| LicenseError::InvalidDocument)
    }
}

/// Each document type is signed in a distinct cryptographic domain.
#[derive(Clone, Copy)]
pub enum Domain {
    License,
    PolicyLease,
    ManagedHook,
}

fn signing_prefix(domain: Domain) -> &'static [u8] {
    match domain {
        Domain::License => b"pilsner-enterprise/license/v1\0",
        Domain::PolicyLease => b"pilsner-enterprise/policy-lease/v1\0",
        Domain::ManagedHook => b"pilsner-enterprise/managed-hook/v1\0",
    }
}

pub fn signing_message(
    domain: Domain,
    key_id: &str,
    payload: &[u8],
) -> Result<Vec<u8>, LicenseError> {
    if !valid_id(key_id) || payload.len() > MAX_SIGNED_DOCUMENT_BYTES / 2 {
        return Err(LicenseError::InvalidDocument);
    }
    let mut message = signing_prefix(domain).to_vec();
    message.extend_from_slice(key_id.as_bytes());
    message.push(0);
    message.extend_from_slice(payload);
    Ok(message)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    key_id: String,
    payload: String,
    signature: String,
}

/// Assemble an envelope around the exact bytes an external issuer signed.
pub fn signed_envelope(
    key_id: &str,
    payload: &[u8],
    signature: &[u8; 64],
) -> Result<String, LicenseError> {
    if !valid_id(key_id) || payload.len() > MAX_SIGNED_DOCUMENT_BYTES / 2 {
        return Err(LicenseError::InvalidDocument);
    }
    serde_json::to_string(&Envelope {
        key_id: key_id.to_owned(),
        payload: URL_SAFE_NO_PAD.encode(payload),
        signature: URL_SAFE_NO_PAD.encode(signature),
    })
    .map_err(|_| LicenseError::InvalidDocument)
}

pub(crate) fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'@'))
}
