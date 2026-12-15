use anyhow::{Result, ensure};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const BEGIN: u8 = 0x10;
const CHUNK: u8 = 0x11;
const END: u8 = 0x12;
const MAX_ACTIVE: usize = 4;
const MAX_TOTAL: usize = 16 * 1024 * 1024;
const MAX_FILE: usize = 5 * 1024 * 1024;
const MAX_CHUNK: usize = 256 * 1024;
const LIFETIME: Duration = Duration::from_secs(600);
// Bound total reservations across sockets, including incomplete transfers.
static HOST_BYTES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(64 * 1024 * 1024);

#[derive(Default)]
pub(super) struct Uploads {
    active: HashMap<String, Active>,
}

pub(super) struct Finished {
    pub request_id: String,
    pub file_name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub modified_at: Option<i64>,
}

struct Active {
    _reservation: tokio::sync::SemaphorePermit<'static>,
    file_name: String,
    mime_type: String,
    modified_at: Option<i64>,
    size: usize,
    started: Instant,
    bytes: Option<Vec<u8>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Begin {
    mime: String,
    size: usize,
    encoding: String,
    modified_at: Option<String>,
    file_name: Option<String>,
    #[serde(rename = "revision")]
    _revision: Option<String>,
}

fn parse_time(value: Option<&str>) -> Result<Option<i64>> {
    value
        .map(|time| {
            DateTime::parse_from_rfc3339(time)
                .map(|timestamp| timestamp.timestamp_millis())
                .map_err(|_| anyhow::anyhow!("invalid upload modification time"))
        })
        .transpose()
}

fn valid_id(value: &str) -> bool {
    (1..=255).contains(&value.len()) && !value.chars().any(char::is_control)
}

fn valid_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && name.trim() == name
        && !matches!(name, "." | "..")
        && !name.ends_with('.')
        && !name
            .chars()
            .any(|ch| ch.is_control() || "/\\:<>|\"?*".contains(ch))
}

fn valid_mime(mime: &str) -> bool {
    mime.len() <= 127
        && mime.split_once('/').is_some_and(|(left, right)| {
            [left, right].into_iter().all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&byte))
            })
        })
}

pub(super) fn decode_id(bytes: &[u8]) -> Result<Option<&str>> {
    if !matches!(bytes.first(), Some(&BEGIN | &CHUNK | &END)) {
        return Ok(None);
    }
    let len = usize::from(
        *bytes
            .get(1)
            .ok_or_else(|| anyhow::anyhow!("missing upload frame ID"))?,
    );
    let raw = bytes
        .get(2..2 + len)
        .ok_or_else(|| anyhow::anyhow!("truncated upload frame ID"))?;
    let id = std::str::from_utf8(raw).map_err(|_| anyhow::anyhow!("invalid upload frame ID"))?;
    ensure!(valid_id(id), "invalid upload frame ID");
    Ok(Some(id))
}

impl Uploads {
    pub(super) fn contains(&self, id: &str) -> bool {
        self.active.contains_key(id)
    }

    pub(super) fn cancel(&mut self, id: &str) {
        self.active.remove(id);
    }

    pub(super) fn expire(&mut self) {
        self.expire_at(Instant::now());
    }

    fn expire_at(&mut self, now: Instant) {
        self.active
            .retain(|_, slot| now.duration_since(slot.started) < LIFETIME);
    }

    pub(super) fn announce(&mut self, m: &Value) -> Result<()> {
        let now = Instant::now();
        self.expire_at(now);
        let string = |key| {
            m[key]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("invalid upload announcement"))
        };
        let id = string("requestId")?;
        ensure!(valid_id(id), "invalid upload request ID");
        ensure!(
            self.active.remove(id).is_none(),
            "duplicate upload announcement"
        );
        ensure!(
            m["type"] == "file.upload.request",
            "invalid upload announcement"
        );
        let file_name = string("fileName")?;
        ensure!(valid_name(file_name), "invalid upload file name");
        let mime_type = string("mimeType")?;
        ensure!(valid_mime(mime_type), "invalid upload media type");
        let size = m["size"]
            .as_u64()
            .and_then(|size| usize::try_from(size).ok())
            .filter(|size| *size <= MAX_FILE)
            .ok_or_else(|| anyhow::anyhow!("invalid upload size"))?;
        let modified_at = match m.get("modifiedAt") {
            None => None,
            Some(value) => {
                parse_time(Some(value.as_str().ok_or_else(|| {
                    anyhow::anyhow!("invalid upload modification time")
                })?))?
            }
        };
        ensure!(self.active.len() < MAX_ACTIVE, "too many active uploads");
        let reserved: usize = self.active.values().map(|slot| slot.size).sum();
        ensure!(
            size <= MAX_TOTAL - reserved,
            "upload reservation limit reached"
        );
        self.active.insert(
            id.into(),
            Active {
                _reservation: HOST_BYTES
                    .try_acquire_many(size as u32)
                    .map_err(|_| anyhow::anyhow!("host upload reservation limit reached"))?,
                file_name: file_name.into(),
                mime_type: mime_type.into(),
                modified_at,
                size,
                started: now,
                bytes: None,
            },
        );
        Ok(())
    }

    pub(super) fn receive(&mut self, bytes: &[u8]) -> Result<Option<Finished>> {
        self.expire();
        let Some(id) = decode_id(bytes)? else {
            return Ok(None);
        };
        let body = &bytes[2 + id.len()..];
        // Own the slot while validating. Any malformed frame cancels it, so
        // it cannot finish with an ambiguous or partially accepted body.
        let mut slot = self
            .active
            .remove(id)
            .ok_or_else(|| anyhow::anyhow!("upload was not announced or expired"))?;
        match bytes[0] {
            BEGIN => {
                ensure!(slot.bytes.is_none(), "duplicate upload begin");
                let size = body
                    .first_chunk::<2>()
                    .map(|size| usize::from(u16::from_be_bytes(*size)))
                    .ok_or_else(|| anyhow::anyhow!("missing upload metadata length"))?;
                ensure!(body.len() == 2 + size, "invalid upload metadata length");
                let metadata: Begin = serde_json::from_slice(&body[2..])
                    .map_err(|_| anyhow::anyhow!("invalid upload begin metadata"))?;
                ensure!(
                    metadata.encoding == "binary"
                        && metadata.size == slot.size
                        && metadata.mime == slot.mime_type
                        && metadata.file_name.is_none_or(|name| name == slot.file_name)
                        && parse_time(metadata.modified_at.as_deref())? == slot.modified_at,
                    "upload begin conflicts with announcement"
                );
                slot.bytes = Some(Vec::with_capacity(slot.size));
            }
            CHUNK => {
                let received = slot
                    .bytes
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("upload chunk before begin"))?;
                ensure!(
                    !body.is_empty() && body.len() <= MAX_CHUNK,
                    "invalid upload chunk size"
                );
                ensure!(
                    body.len() <= slot.size - received.len(),
                    "upload exceeds announced size"
                );
                received.extend_from_slice(body);
            }
            END => {
                let received = slot
                    .bytes
                    .ok_or_else(|| anyhow::anyhow!("upload end before begin"))?;
                ensure!(
                    body.is_empty() && received.len() == slot.size,
                    "upload ended at the wrong size"
                );
                return Ok(Some(Finished {
                    request_id: id.into(),
                    file_name: slot.file_name,
                    mime_type: slot.mime_type,
                    bytes: received,
                    modified_at: slot.modified_at,
                }));
            }
            _ => unreachable!("file frame opcode"),
        }
        slot.started = Instant::now();
        self.active.insert(id.into(), slot);
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn announcement(id: &str, size: usize) -> Value {
        json!({"type":"file.upload.request","requestId":id,"fileName":"fixture.png",
            "mimeType":"image/png","size":size,"modifiedAt":"2026-01-01T00:00:00.000Z"})
    }

    fn frame(op: u8, id: &str, body: &[u8]) -> Vec<u8> {
        [&[op, id.len() as u8], id.as_bytes(), body].concat()
    }

    fn start(id: &str, size: usize) -> Vec<u8> {
        let metadata = serde_json::to_vec(&json!({"mime":"image/png","size":size,
            "encoding":"binary","modifiedAt":"2026-01-01T00:00:00.000Z","fileName":"fixture.png"}))
        .unwrap();
        frame(
            BEGIN,
            id,
            &[&(metadata.len() as u16).to_be_bytes(), metadata.as_slice()].concat(),
        )
    }

    #[test]
    fn pinned_frames_are_ordered_and_private_to_their_socket() {
        let mut one = Uploads::default();
        let mut other = Uploads::default();
        let id = "fixture";
        one.announce(&announcement(id, 3)).unwrap();
        assert_eq!(decode_id(&[0x01]).unwrap(), None);
        assert!(one.receive(&[0x01]).unwrap().is_none());
        assert_eq!(decode_id(&frame(CHUNK, id, b"abc")).unwrap(), Some(id));
        assert!(other.receive(&start(id, 3)).is_err());
        assert!(one.receive(&start(id, 3)).unwrap().is_none());
        assert!(other.receive(&frame(CHUNK, id, b"abc")).is_err());
        assert!(one.receive(&frame(CHUNK, id, b"abc")).unwrap().is_none());
        let complete = one.receive(&frame(END, id, b"")).unwrap().unwrap();
        assert_eq!(
            (
                complete.request_id.as_str(),
                complete.file_name.as_str(),
                complete.mime_type.as_str()
            ),
            (id, "fixture.png", "image/png")
        );
        assert_eq!(complete.bytes, b"abc");
        assert_eq!(complete.modified_at, Some(1_767_225_600_000));
        assert!(one.receive(&frame(END, id, b"")).is_err());
    }

    #[test]
    fn malformed_and_duplicate_frames_cancel_the_reservation() {
        let mut uploads = Uploads::default();
        for invalid in [
            frame(CHUNK, "id", b"x"),
            frame(END, "id", b""),
            start("id", 2),
            frame(BEGIN, "id", b"\0\x01"),
        ] {
            uploads.announce(&announcement("id", 1)).unwrap();
            assert!(uploads.receive(&invalid).is_err());
            assert!(uploads.receive(&start("id", 1)).is_err());
        }
        uploads.announce(&announcement("id", 1)).unwrap();
        assert!(uploads.announce(&announcement("id", 1)).is_err());
        assert!(uploads.receive(&start("id", 1)).is_err());
        uploads.announce(&announcement("id", 1)).unwrap();
        uploads.receive(&start("id", 1)).unwrap();
        assert!(uploads.receive(&start("id", 1)).is_err());
        uploads.announce(&announcement("id", 1)).unwrap();
        uploads.receive(&start("id", 1)).unwrap();
        assert!(uploads.receive(&frame(CHUNK, "id", b"too long")).is_err());
        assert!(uploads.receive(&frame(END, "id", b"")).is_err());
        assert!(decode_id(&[BEGIN, 2, b'x']).is_err());
        assert!(decode_id(&[CHUNK, 1, 0xff]).is_err());
        let mut invalid = announcement("id", 1);
        invalid["fileName"] = json!("../bad");
        assert!(uploads.announce(&invalid).is_err());
    }

    #[test]
    fn reservation_chunk_size_and_expiration_limits() {
        let mut uploads = Uploads::default();
        assert!(
            uploads
                .announce(&announcement("large", MAX_FILE + 1))
                .is_err()
        );
        for id in ["a", "b", "c"] {
            uploads.announce(&announcement(id, MAX_FILE)).unwrap();
        }
        assert!(
            uploads
                .announce(&announcement("d", MAX_TOTAL - 3 * MAX_FILE + 1))
                .is_err()
        );
        uploads
            .announce(&announcement("d", MAX_TOTAL - 3 * MAX_FILE))
            .unwrap();
        assert!(uploads.announce(&announcement("e", 0)).is_err());
        uploads.cancel("b");
        uploads.announce(&announcement("e", MAX_FILE)).unwrap();
        uploads.receive(&start("e", MAX_FILE)).unwrap();
        assert!(
            uploads
                .receive(&frame(CHUNK, "e", &vec![0; MAX_CHUNK + 1]))
                .is_err()
        );
        uploads.announce(&announcement("e", MAX_CHUNK)).unwrap();
        uploads.receive(&start("e", MAX_CHUNK)).unwrap();
        uploads
            .receive(&frame(CHUNK, "e", &vec![0; MAX_CHUNK]))
            .unwrap();
        assert_eq!(
            uploads
                .receive(&frame(END, "e", b""))
                .unwrap()
                .unwrap()
                .bytes
                .len(),
            MAX_CHUNK
        );
        uploads.expire_at(Instant::now() + LIFETIME);
        assert!(uploads.receive(&start("a", MAX_FILE)).is_err());
        uploads.announce(&announcement("a", 0)).unwrap();
        uploads.receive(&start("a", 0)).unwrap();
        assert!(
            uploads
                .receive(&frame(END, "a", b""))
                .unwrap()
                .unwrap()
                .bytes
                .is_empty()
        );
    }
}
