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

/// A launch-only password never becomes part of the saved configuration.
#[derive(Clone, Default)]
pub struct Standalone {
    pub(crate) password: Option<Verifier>,
}

impl Standalone {
    pub fn with_password(input: &str) -> Result<Self> {
        Ok(Self {
            password: Some(Verifier::derive(input)?),
        })
    }

    pub fn has_password(&self) -> bool {
        self.password.is_some()
    }

    // Only the supervising CLI and its replacement worker use this private pipe.
    pub fn write_password(&self, mut output: impl std::io::Write) -> Result<()> {
        let Some(password) = &self.password else {
            anyhow::bail!("missing launch password");
        };
        output.write_all(PREFIX.as_bytes())?;
        output.write_all(&password.0)?;
        Ok(())
    }

    pub fn read_password(mut input: impl std::io::Read) -> Result<Self> {
        let mut prefix = [0; PREFIX.len()];
        let mut record = [0; RECORD_LEN];
        input.read_exact(&mut prefix)?;
        ensure!(
            prefix == PREFIX.as_bytes(),
            "invalid launch password record"
        );
        input.read_exact(&mut record)?;
        ensure!(input.read(&mut [0])? == 0, "invalid launch password record");
        Ok(Self {
            password: Some(Verifier(record)),
        })
    }
}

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

pub(super) fn valid(password: &str) -> bool {
    (12..=256).contains(&password.len())
        && !password.chars().any(char::is_control)
        && password.trim() == password
}

pub fn create_password_verifier(password: &str) -> Result<String> {
    let verifier = Verifier::derive(password)?;
    Ok(format!(
        "{PREFIX}{}",
        base16ct::lower::encode_string(&verifier.0)
    ))
}

impl Verifier {
    fn derive(password: &str) -> Result<Self> {
        ensure!(valid(password), "invalid daemon password");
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
        Ok(Self(record))
    }

    pub(super) fn check(&self, input: &str) -> bool {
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

// A lease is also cloned into jobs and download tickets. Only count authenticated
// sockets when reporting a rotation; an old socket can finish closing later.
pub(super) struct Sessions {
    revision: watch::Sender<FileRevision>,
    sockets: std::sync::Mutex<(Arc<()>, uuid::Uuid)>,
}

impl Sessions {
    pub fn new(initial: FileRevision) -> Self {
        Self {
            revision: watch::channel(initial).0,
            sockets: std::sync::Mutex::new((Arc::new(()), uuid::Uuid::new_v4())),
        }
    }

    pub fn register(&self, lease: &Lease) -> Result<Arc<()>> {
        let epoch = self.sockets.lock().unwrap();
        ensure!(matches!(lease.has_changed(), Ok(false)), "password changed");
        Ok(Arc::clone(&epoch.0))
    }

    pub fn push_generation(&self, lease: &Lease) -> Option<uuid::Uuid> {
        let epoch = self.sockets.lock().unwrap();
        matches!(lease.has_changed(), Ok(false)).then_some(epoch.1)
    }

    pub fn active_push_generation(&self) -> uuid::Uuid {
        self.sockets.lock().unwrap().1
    }

    pub fn observe_push_file_revision(&self, revision: FileRevision) -> Option<uuid::Uuid> {
        let mut epoch = self.sockets.lock().unwrap();
        if self.changed(&revision) {
            *epoch = (Arc::new(()), uuid::Uuid::new_v4());
            self.revision.send_replace(revision);
            return None;
        }
        Some(epoch.1)
    }

    pub fn changed(&self, value: &FileRevision) -> bool {
        *self.revision.borrow() != *value
    }

    pub fn revoke(&self, value: FileRevision) -> usize {
        let mut epoch = self.sockets.lock().unwrap();
        let count = Arc::strong_count(&epoch.0) - 1;
        *epoch = (Arc::new(()), uuid::Uuid::new_v4());
        self.revision.send_replace(value);
        count
    }

    fn file_login(&self, value: FileRevision) -> Lease {
        let mut epoch = self.sockets.lock().unwrap();
        if self.changed(&value) {
            *epoch = (Arc::new(()), uuid::Uuid::new_v4());
            self.revision.send_replace(value);
        }
        self.revision.subscribe()
    }
}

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
        let Some(verifier) = config.effective_verifier().cloned() else {
            let expected = config.password().ok()??;
            if !bool::from(expected.as_bytes().ct_eq(supplied.as_bytes())) {
                return None;
            }
            // Existing installations can rotate a file before asking for reload.
            let latest = Some(revision(&expected));
            return Some(self.password_sessions.file_login(latest));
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
        (config.effective_verifier() == Some(&verified))
            .then(|| self.password_sessions.revision.subscribe())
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
