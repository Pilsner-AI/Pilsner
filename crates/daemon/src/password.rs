//! An owner-managed verifier, independent of operator-provided password files.
use crate::Host;
use anyhow::{Result, ensure};
use ring::{
    pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use std::{num::NonZeroU32, sync::Arc};
use subtle::ConstantTimeEq;
use tokio::sync::watch;
use zeroize::Zeroizing;

const PREFIX: &str = "pbkdf2-sha256-v1:";
const ROUNDS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();
const SALT_LEN: usize = 16;
const RECORD_LEN: usize = SALT_LEN + 32;

#[derive(Clone, Eq, PartialEq, serde::Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct Verifier([u8; RECORD_LEN]);

impl TryFrom<String> for Verifier {
    type Error = &'static str;
    fn try_from(encoded: String) -> std::result::Result<Self, Self::Error> {
        let invalid = "invalid password verifier";
        let bytes = encoded.strip_prefix(PREFIX).ok_or(invalid)?;
        if bytes.len() != RECORD_LEN * 2 {
            return Err(invalid);
        }
        let mut record = [0; RECORD_LEN];
        base16ct::lower::decode(bytes, &mut record).map_err(|_| invalid)?;
        Ok(Self(record))
    }
}

pub fn create_password_verifier(password: &str) -> Result<String> {
    ensure!(
        (12..=256).contains(&password.len())
            && !password.chars().any(char::is_control)
            && password.trim() == password,
        "invalid daemon password"
    );
    let mut record = [0; RECORD_LEN];
    let (salt, digest) = record.split_at_mut(SALT_LEN);
    SystemRandom::new()
        .fill(salt)
        .map_err(|_| anyhow::anyhow!("could not create password salt"))?;
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        ROUNDS,
        salt,
        password.as_bytes(),
        digest,
    );
    Ok(format!(
        "{PREFIX}{}",
        base16ct::lower::encode_string(&record)
    ))
}

impl Verifier {
    fn check(&self, input: &str) -> bool {
        let (salt, digest) = self.0.split_at(SALT_LEN);
        pbkdf2::verify(
            pbkdf2::PBKDF2_HMAC_SHA256,
            ROUNDS,
            salt,
            input.as_bytes(),
            digest,
        )
        .is_ok()
    }
}

pub(super) type FileRevision = Option<Zeroizing<[u8; 32]>>;
pub(super) type Lease = watch::Receiver<FileRevision>;

pub(super) enum Upgrade {
    HelloOnly,
    Refused,
    Verified(Lease),
}

// This in-memory change marker is never accepted as a login credential.
pub(super) fn revision(secret: &str) -> Zeroizing<[u8; 32]> {
    use sha2::{Digest, Sha256};
    Zeroizing::new(Sha256::digest(secret.as_bytes()).into())
}

impl Host {
    pub(super) async fn password_login(&self, supplied: &str) -> Option<Lease> {
        if !(12..=256).contains(&supplied.len()) {
            return None;
        }
        let config = self.config.read().await;
        let Some(verifier) = config.password_verifier.clone() else {
            let expected = config.password().ok()??;
            if !bool::from(expected.as_bytes().ct_eq(supplied.as_bytes())) {
                return None;
            }
            // Existing installations can rotate a file before asking for reload.
            let latest = Some(revision(&expected));
            self.password_sessions.send_if_modified(|active| {
                if *active == latest {
                    return false;
                }
                *active = latest;
                true
            });
            return Some(self.password_sessions.subscribe());
        };
        drop(config);
        // A cancelled socket must not release the CPU slot while hashing continues.
        let permit = Arc::clone(&self.password_checks).try_acquire_owned().ok()?;
        let input = Zeroizing::new(supplied.to_owned());
        let verified = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            verifier.check(&input).then_some(verifier)
        })
        .await
        .ok()??;
        let config = self.config.read().await;
        (config.password_verifier.as_ref() == Some(&verified))
            .then(|| self.password_sessions.subscribe())
    }
}

pub(super) async fn revoked(lease: &mut Option<Lease>) {
    match lease {
        Some(lease) => {
            let _ = lease.changed().await;
        }
        None => std::future::pending().await,
    }
}
