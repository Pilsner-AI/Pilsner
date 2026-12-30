use crate::Receipt;
use anyhow::{Context, Result, ensure};
use hmac::{Hmac, KeyInit, Mac};
use pilsner_enterprise::http::hex32;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{fs, io::Read, path::Path};
use zeroize::Zeroizing;

pub const MAX_REQUEST: usize = 4_096;
pub const MAX_REPLY: usize = 280_000;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u16,
    pub receipt: Receipt,
    pub mac: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub version: u16,
    pub receipt: Receipt,
    pub signed_license: String,
    pub mac: String,
}

fn tag(key: &[u8; 32], receipt: &Receipt, license: Option<&str>) -> Result<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("fixed HMAC key length");
    mac.update(if license.is_some() {
        b"pilsner/fulfillment/reply/v1\0"
    } else {
        b"pilsner/fulfillment/request/v1\0"
    });
    mac.update(&serde_json::to_vec(receipt)?);
    if let Some(license) = license {
        mac.update(b"\0");
        mac.update(license.as_bytes());
    }
    Ok(mac)
}

fn verify(mac: Hmac<Sha256>, version: u16, encoded: &str) -> Result<()> {
    ensure!(version == 1, "unsupported fulfillment version");
    mac.verify_slice(&hex32(encoded)?)
        .context("invalid fulfillment authentication")
}

pub fn read_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        fs::metadata(path)?.is_file(),
        "fulfillment input must be a regular file"
    );
    let mut data = Vec::new();
    fs::File::open(path)?
        .take((limit + 1) as u64)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "fulfillment input too large");
    Ok(data)
}

pub fn read_key(path: &Path) -> Result<Zeroizing<[u8; 32]>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            fs::metadata(path)?.permissions().mode() & 0o077 == 0,
            "handoff key file must be private"
        );
    }
    let data = Zeroizing::new(read_file(path, 128)?);
    Ok(Zeroizing::new(hex32(std::str::from_utf8(&data)?.trim())?))
}

impl Request {
    pub fn verify(&self, key: &[u8; 32]) -> Result<()> {
        verify(tag(key, &self.receipt, None)?, self.version, &self.mac)
    }
}

impl Reply {
    pub fn create(receipt: Receipt, signed_license: String, key: &[u8; 32]) -> Result<Self> {
        let mac = base16ct::lower::encode_string(
            &tag(key, &receipt, Some(&signed_license))?
                .finalize()
                .into_bytes(),
        );
        Ok(Self {
            version: 1,
            receipt,
            signed_license,
            mac,
        })
    }
}
