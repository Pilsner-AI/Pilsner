//! Endpoint Noise framing for the protected v2 Paseo transport.
//!
//! A relay routes ciphertext unchanged. These types belong on the daemon and
//! client endpoints; the server never receives or stores their secret keys.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use snow::{Builder, HandshakeState, Keypair, TransportState, params::NoiseParams};

const PROTOCOL: &str = "Noise_NK_25519_ChaChaPoly_SHA256";
const PROLOGUE: &[u8] = b"paseo-relay-e2ee/1";
const MAX_WIRE: usize = 32 * 1024 * 1024 - 14;
const MAX_CHUNK_DATA: usize = 65_513;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("protected relay Noise error: {0}")]
    Noise(#[from] snow::Error),
    #[error("invalid protected relay framing: {0}")]
    Framing(&'static str),
    #[error("invalid protected relay envelope: {0}")]
    Envelope(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub bytes: Vec<u8>,
}

/// WebSocket representation of a protected application frame.
pub enum WireFrame {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Serialize, Deserialize)]
struct Hello {
    #[serde(rename = "type")]
    kind: String,
    key: String,
    protected: Envelope,
}

#[derive(Serialize, Deserialize)]
struct Ready {
    #[serde(rename = "type")]
    kind: String,
    protected: Envelope,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    v: u8,
    message: String,
}

pub struct Initiator {
    handshake: HandshakeState,
    binary: bool,
}

pub struct Channel {
    transport: Option<TransportState>,
    binary: bool,
}

fn builder() -> Result<Builder<'static>, Error> {
    let params: NoiseParams = PROTOCOL.parse()?;
    Ok(Builder::new(params))
}

pub fn generate_identity() -> Result<Keypair, Error> {
    Ok(builder()?.generate_keypair()?)
}

impl Initiator {
    pub fn start(public_key: &[u8], binary: bool) -> Result<(Self, String), Error> {
        if public_key.len() != 32 {
            return Err(Error::Framing("invalid daemon public key length"));
        }
        let mut handshake = builder()?
            .prologue(PROLOGUE)?
            .remote_public_key(public_key)?
            .build_initiator()?;
        let legacy_public = generate_identity()?.public;
        let mut output = [0; 96];
        let length = handshake.write_message(&[1, u8::from(binary)], &mut output)?;
        let raw = serde_json::to_string(&Hello {
            kind: "e2ee_hello".into(),
            key: STANDARD.encode(legacy_public),
            protected: Envelope {
                v: 1,
                message: STANDARD.encode(&output[..length]),
            },
        })?;
        Ok((Self { handshake, binary }, raw))
    }

    pub fn finish(mut self, ready: &str) -> Result<Channel, Error> {
        if ready.len() > 4096 {
            return Err(Error::Framing("oversized ready"));
        }
        let ready: Ready = serde_json::from_str(ready)?;
        if ready.kind != "e2ee_ready" {
            return Err(Error::Framing("expected ready"));
        }
        let binary = decode(&mut self.handshake, ready.protected)?;
        if binary && !self.binary {
            return Err(Error::Framing("unsupported transport parameter"));
        }
        Ok(Channel {
            transport: Some(self.handshake.into_transport_mode()?),
            binary,
        })
    }
}

pub fn accept(secret_key: &[u8], hello: &str) -> Result<(Channel, String), Error> {
    if secret_key.len() != 32 {
        return Err(Error::Framing("invalid daemon secret key length"));
    }
    if hello.len() > 4096 {
        return Err(Error::Framing("oversized hello"));
    }
    let hello: Hello = serde_json::from_str(hello)?;
    if hello.kind != "e2ee_hello" {
        return Err(Error::Framing("expected hello"));
    }
    let mut handshake = builder()?
        .prologue(PROLOGUE)?
        .local_private_key(secret_key)?
        .build_responder()?;
    let binary = decode(&mut handshake, hello.protected)?;
    let mut output = [0; 96];
    let length = handshake.write_message(&[1, u8::from(binary)], &mut output)?;
    let ready = serde_json::to_string(&Ready {
        kind: "e2ee_ready".into(),
        protected: Envelope {
            v: 1,
            message: STANDARD.encode(&output[..length]),
        },
    })?;
    Ok((
        Channel {
            transport: Some(handshake.into_transport_mode()?),
            binary,
        },
        ready,
    ))
}

fn decode(handshake: &mut HandshakeState, envelope: Envelope) -> Result<bool, Error> {
    if envelope.v != 1 {
        return Err(Error::Framing("unsupported envelope version"));
    }
    let payload = STANDARD
        .decode(envelope.message)
        .map_err(|_| Error::Framing("invalid base64"))?;
    let mut output = [0; 96];
    let len = handshake.read_message(&payload, &mut output)?;
    match &output[..len] {
        [1, flag @ (0 | 1)] => Ok(*flag == 1),
        _ => Err(Error::Framing("unknown transport parameters")),
    }
}

impl Channel {
    pub fn encode(&mut self, frame: &Frame) -> Result<WireFrame, Error> {
        let mut transport = self
            .transport
            .take()
            .ok_or(Error::Framing("channel is closed"))?;
        let count = frame.bytes.len().div_ceil(MAX_CHUNK_DATA).max(1);
        let wire_len = frame.bytes.len().saturating_add(count.saturating_mul(24));
        if wire_len > MAX_WIRE || (!self.binary && wire_len.div_ceil(3) * 4 > MAX_WIRE) {
            return Err(Error::Framing("record exceeds relay limit"));
        }
        let mut wire = Vec::with_capacity(wire_len);
        let mut plaintext = vec![0; MAX_CHUNK_DATA + 6];
        let mut ciphertext = vec![0; u16::MAX as usize];
        let total = (frame.bytes.len() as u32).to_be_bytes();
        for index in 0..count {
            let start = index * MAX_CHUNK_DATA;
            let data = &frame.bytes[start..(start + MAX_CHUNK_DATA).min(frame.bytes.len())];
            plaintext[0] = u8::from(frame.kind == Kind::Binary);
            plaintext[1] = u8::from(index == 0) | (u8::from(index + 1 == count) << 1);
            plaintext[2..6].copy_from_slice(&total);
            plaintext[6..6 + data.len()].copy_from_slice(data);
            let len = transport.write_message(&plaintext[..6 + data.len()], &mut ciphertext)?;
            wire.extend_from_slice(&(len as u16).to_be_bytes());
            wire.extend_from_slice(&ciphertext[..len]);
        }
        self.transport = Some(transport);
        Ok(if self.binary {
            WireFrame::Binary(wire)
        } else {
            WireFrame::Text(STANDARD.encode(wire))
        })
    }

    pub fn decode(&mut self, frame: WireFrame) -> Result<Frame, Error> {
        let mut transport = self
            .transport
            .take()
            .ok_or(Error::Framing("channel is closed"))?;
        let wire = match frame {
            WireFrame::Binary(bytes) if self.binary && bytes.len() <= MAX_WIRE => bytes,
            WireFrame::Text(text) if !self.binary && text.len() <= MAX_WIRE => STANDARD
                .decode(text)
                .map_err(|_| Error::Framing("invalid base64"))?,
            _ => return Err(Error::Framing("wrong WebSocket frame kind or size")),
        };
        let mut data = Vec::new();
        let mut selected = None;
        let mut offset = 0;
        let mut plaintext = vec![0; MAX_CHUNK_DATA + 6];
        while offset < wire.len() {
            let length = wire
                .get(offset..offset + 2)
                .ok_or(Error::Framing("missing chunk length"))?;
            let size = u16::from_be_bytes([length[0], length[1]]) as usize;
            offset += 2;
            if size < 22 {
                return Err(Error::Framing("truncated authenticated chunk"));
            }
            let record = wire
                .get(offset..offset + size)
                .ok_or(Error::Framing("truncated record"))?;
            offset += size;
            let read = transport.read_message(record, &mut plaintext)?;
            if read < 6 {
                return Err(Error::Framing("invalid chunk header"));
            }
            let kind = match plaintext[0] {
                0 => Kind::Text,
                1 => Kind::Binary,
                _ => return Err(Error::Framing("unknown application frame kind")),
            };
            let flags = plaintext[1];
            let total =
                u32::from_be_bytes(plaintext[2..6].try_into().expect("fixed slice")) as usize;
            let first = selected.is_none();
            let final_chunk = offset == wire.len();
            if flags != u8::from(first) | (u8::from(final_chunk) << 1)
                || total > wire.len()
                || (!final_chunk && read - 6 != MAX_CHUNK_DATA)
                || (!first && read == 6)
            {
                return Err(Error::Framing("invalid record size or chunk order"));
            }
            if let Some((previous, length)) = selected {
                if kind != previous || total != length {
                    return Err(Error::Framing("inconsistent record metadata"));
                }
            } else {
                selected = Some((kind, total));
                data.reserve(total);
            }
            data.extend_from_slice(&plaintext[6..read]);
            if data.len() > total {
                return Err(Error::Framing("record exceeds declared size"));
            }
        }
        let (kind, total) = selected.ok_or(Error::Framing("empty record"))?;
        if total != data.len() {
            return Err(Error::Framing("incomplete record"));
        }
        if kind == Kind::Text && std::str::from_utf8(&data).is_err() {
            return Err(Error::Framing("invalid UTF-8 text"));
        }
        self.transport = Some(transport);
        Ok(Frame { kind, bytes: data })
    }
}
