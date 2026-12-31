//! Private local reader for custom mobile notification senders.
#[cfg(unix)]
pub(crate) mod delivery;

use anyhow::{Context, Result};
use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use serde_json::Value;
use std::path::Path;
use zeroize::Zeroizing;

#[cfg(unix)]
fn key(home: &Path, create: bool) -> Result<Option<Zeroizing<[u8; 32]>>> {
    use pilsner_hub_connector::private;
    const KEY_FILE: &str = "mobile-push-key.json";
    const KEY_LOCK: &str = "mobile-push-key.lock";
    let Some(dir) = private::directory(&home.join("identity"), create)? else {
        return Ok(None);
    };
    let lock = create.then(|| private::lock(&dir, KEY_LOCK)).transpose()?;
    if let Some(bytes) = private::read(&dir, KEY_FILE)? {
        let bytes = Zeroizing::new(bytes);
        let decoded = serde_json::from_slice::<[u8; 32]>(&bytes)
            .map_err(|_| anyhow::anyhow!("Invalid private mobile push key"))?;
        return Ok(Some(Zeroizing::new(decoded)));
    }
    if lock.is_none() {
        return Ok(None);
    }
    anyhow::ensure!(
        pilsner_storage::Store::mobile_push_ciphertexts(&home.join("data/pilsner.db"), i64::MIN)?
            .is_empty(),
        "Private mobile push key is missing"
    );
    let mut generated = Zeroizing::new([0; 32]);
    SystemRandom::new()
        .fill(generated.as_mut())
        .map_err(|_| anyhow::anyhow!("Could not create mobile push key"))?;
    private::write(&dir, KEY_FILE, &*generated)?;
    Ok(Some(generated))
}

#[cfg(not(unix))]
fn key(_home: &Path, _create: bool) -> Result<Option<Zeroizing<[u8; 32]>>> {
    anyhow::bail!("Private mobile push storage is unavailable on this platform");
}

fn cipher(key: &[u8; 32]) -> Result<LessSafeKey> {
    let key = UnboundKey::new(&AES_256_GCM, key)
        .map_err(|_| anyhow::anyhow!("Invalid private mobile push key"))?;
    Ok(LessSafeKey::new(key))
}

fn associated(owner: &[u8; 32], fingerprint: &[u8; 32]) -> [u8; 64] {
    let mut result = [0; 64];
    result[..32].copy_from_slice(owner);
    result[32..].copy_from_slice(fingerprint);
    result
}

// Only credential-free admission markers are stored, inside the existing
// encrypted token record. Password grants must reconnect after a host restart.
#[derive(Clone, Copy)]
pub(crate) enum Authority {
    Owner,
    Password {
        generation: uuid::Uuid,
        ingress: Option<uuid::Uuid>,
    },
}
impl Authority {
    fn put(self, data: &mut Vec<u8>) {
        match self {
            Self::Owner => data.push(1),
            Self::Password {
                generation,
                ingress,
            } => {
                data.push(if ingress.is_some() { 3 } else { 2 });
                data.extend_from_slice(generation.as_bytes());
                if let Some(ingress) = ingress {
                    data.extend_from_slice(ingress.as_bytes());
                }
            }
        }
    }

    fn read(data: &[u8]) -> Result<(Option<Self>, &[u8])> {
        match data.first() {
            Some(1) => Ok((Some(Self::Owner), &data[1..])),
            Some(2 | 3) if data.len() > if data[0] == 3 { 33 } else { 17 } => {
                let generation = uuid::Uuid::from_slice(&data[1..17])?;
                let (ingress, start) = if data[0] == 3 {
                    (Some(uuid::Uuid::from_slice(&data[17..33])?), 33)
                } else {
                    (None, 17)
                };
                Ok((
                    Some(Self::Password {
                        generation,
                        ingress,
                    }),
                    &data[start..],
                ))
            }
            _ => Ok((None, data)), // legacy record, keep available for explicit revocation
        }
    }
}

pub(crate) fn seal(
    home: &Path,
    owner: [u8; 32],
    fingerprint: [u8; 32],
    token: &str,
    authority: Authority,
) -> Result<Vec<u8>> {
    let key = key(home, true)?.context("Private mobile push key is unavailable")?;
    let mut nonce = [0; 12];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| anyhow::anyhow!("Could not encrypt mobile token"))?;
    let mut data = Zeroizing::new(Vec::with_capacity(token.len() + 49));
    authority.put(&mut data);
    data.extend_from_slice(token.as_bytes());
    anyhow::ensure!(
        data.len() + 28 <= 512,
        "Mobile push registration exceeds storage limits"
    );
    cipher(&key)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(associated(&owner, &fingerprint)),
            &mut *data,
        )
        .map_err(|_| anyhow::anyhow!("Could not encrypt mobile token"))?;
    let mut sealed = nonce.to_vec();
    sealed.extend_from_slice(&data);
    Ok(sealed)
}

/// Intentionally has no Debug or serialization implementation.
pub struct LocalRegistration {
    #[cfg(unix)]
    target: ([u8; 32], [u8; 32]),
    token: Zeroizing<String>,
    #[cfg(unix)]
    authority: Authority,
    preferences: Option<Value>,
}
impl LocalRegistration {
    pub fn token(&self) -> &str {
        &self.token
    }
    /// Explicit normalized preferences. A legacy registration without preferences
    /// returns `None`; the caller chooses how to handle those registrations.
    pub fn preferences(&self) -> Option<&Value> {
        self.preferences.as_ref()
    }
}

/// Read active registrations for an operator-controlled local sender.
///
/// Run under the daemon's local Unix account with access to its data and private
/// identity directories. For a restore, back up `identity/mobile-push-key.json`
/// separately from the database and preserve its owner-only permissions.
/// Refresh before sending so revocations and expired leases take effect.
pub fn load_local_registrations(home: &Path) -> Result<Vec<LocalRegistration>> {
    let rows = pilsner_storage::Store::mobile_push_ciphertexts(
        &home.join("data/pilsner.db"),
        chrono::Utc::now().timestamp_millis(),
    )?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let key = key(home, false)?.context("Private mobile push key is unavailable")?;
    let cipher = cipher(&key)?;
    rows.into_iter()
        .filter_map(|row| {
            let result = (|| -> Result<Option<LocalRegistration>> {
                let mut encrypted = Zeroizing::new(row.sealed);
                let (nonce, encrypted) = encrypted.split_at_mut(12);
                let nonce = Nonce::try_assume_unique_for_key(nonce)
                    .map_err(|_| anyhow::anyhow!("Invalid private mobile push registration"))?;
                let plaintext = cipher
                    .open_in_place(
                        nonce,
                        Aad::from(associated(&row.owner, &row.fingerprint)),
                        encrypted,
                    )
                    .map_err(|_| anyhow::anyhow!("Invalid private mobile push registration"))?;
                let (Some(authority), plaintext) = Authority::read(plaintext)? else {
                    return Ok(None);
                };
                let text = std::str::from_utf8(plaintext)
                    .map_err(|_| anyhow::anyhow!("Invalid private mobile push registration"))?;
                let _ = authority;
                Ok(Some(LocalRegistration {
                    #[cfg(unix)]
                    target: (row.owner, row.fingerprint),
                    token: Zeroizing::new(text.into()),
                    #[cfg(unix)]
                    authority,
                    preferences: row.preferences,
                }))
            })();
            result.transpose()
        })
        .collect()
}
