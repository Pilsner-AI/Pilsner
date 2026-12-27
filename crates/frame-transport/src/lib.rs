// SPDX-License-Identifier: Apache-2.0
#![forbid(unsafe_code)]
//! Ordered physical envelopes for an optionally compressed logical frame.
use anyhow::{Result, anyhow, ensure};
use bytes::{Bytes, BytesMut};
use flate2::{Compression, Decompress, FlushDecompress, Status, write::DeflateEncoder};
use std::io::{self, Write};
use tokio::{sync::Semaphore, task::JoinHandle};

#[cfg(test)]
mod tests;

pub const PHYSICAL_BYTES: usize = 512 * 1024;
pub const LOGICAL_BYTES: usize = 100 * 1024 * 1024;
const HEADER: usize = 4;
const OPCODE: u8 = 0x31;
const VERSION: u8 = 1;
const START: u8 = 1;
const END: u8 = 2;
const ENCODED: u8 = 4;
const MIN_COMPRESS: usize = 1024;
static CODEC_JOBS: Semaphore = Semaphore::const_new(2);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Framing {
    pub chunking: bool,
    pub deflate: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Frame {
    Text(String),
    Binary(Bytes),
}

impl Frame {
    pub fn len(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Binary(bytes) => bytes.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn into_bytes(self) -> (Kind, Bytes) {
        match self {
            Self::Text(text) => (Kind::Text, text.into()),
            Self::Binary(bytes) => (Kind::Binary, bytes),
        }
    }
}

impl Framing {
    /// Write the returned frames in order without interleaving other messages.
    pub async fn encode(self, frame: Frame) -> Result<impl Iterator<Item = Frame> + Send> {
        ensure!(frame.len() <= LOGICAL_BYTES, "logical message too large");
        let frame = if self.deflate && frame.len() >= MIN_COMPRESS && !routes_encoded(&frame) {
            let permit = CODEC_JOBS.acquire().await?;
            let (frame, compressed) = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let bytes = match &frame {
                    Frame::Text(text) => text.as_bytes(),
                    Frame::Binary(bytes) => bytes.as_ref(),
                };
                let compressed = compress(bytes)?;
                Ok::<_, anyhow::Error>((frame, compressed))
            })
            .await??;
            if let Some(data) = compressed {
                let kind = if matches!(frame, Frame::Text(_)) {
                    Kind::Text
                } else {
                    Kind::Binary
                };
                return Ok(Frames::Envelope(Chunks::new(
                    kind,
                    data,
                    true,
                    self.chunking,
                )));
            }
            frame
        } else {
            frame
        };
        if self.chunking && frame.len() > PHYSICAL_BYTES {
            let (kind, bytes) = frame.into_bytes();
            Ok(Frames::Envelope(Chunks::new(kind, bytes, false, true)))
        } else {
            Ok(Frames::Raw(Some(frame)))
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
enum Kind {
    Text = 0,
    Binary = 1,
}

enum Frames {
    Raw(Option<Frame>),
    Envelope(Chunks),
}

impl Iterator for Frames {
    type Item = Frame;

    fn next(&mut self) -> Option<Frame> {
        match self {
            Self::Raw(frame) => frame.take(),
            Self::Envelope(chunks) => chunks.next(),
        }
    }
}

struct Chunks {
    kind: Kind,
    bytes: Bytes,
    encoded: u8,
    capacity: usize,
    offset: usize,
}

impl Chunks {
    fn new(kind: Kind, bytes: Bytes, encoded: bool, chunking: bool) -> Self {
        Self {
            kind,
            bytes,
            encoded: if encoded { ENCODED } else { 0 },
            capacity: if chunking {
                PHYSICAL_BYTES - HEADER
            } else {
                LOGICAL_BYTES
            },
            offset: 0,
        }
    }
}

impl Iterator for Chunks {
    type Item = Frame;

    fn next(&mut self) -> Option<Frame> {
        if self.offset == self.bytes.len() {
            return None;
        }
        let end = (self.offset + self.capacity).min(self.bytes.len());
        let mut flags = self.encoded;
        if self.offset == 0 {
            flags |= START;
        }
        if end == self.bytes.len() {
            flags |= END;
        }
        let mut wire = BytesMut::with_capacity(HEADER + end - self.offset);
        wire.extend_from_slice(&[OPCODE, VERSION, self.kind as u8, flags]);
        wire.extend_from_slice(&self.bytes[self.offset..end]);
        self.offset = end;
        Some(Frame::Binary(wire.freeze()))
    }
}

struct Assembly {
    kind: Kind,
    encoded: bool,
    data: Vec<u8>,
}

enum Pending {
    Raw(Frame),
    Envelope {
        kind: Kind,
        encoded: bool,
        data: Bytes,
    },
    Job(JoinHandle<Result<Frame>>),
}

pub struct Decoder {
    framing: Framing,
    limit: usize,
    assembly: Option<Assembly>,
    pending: Option<Pending>,
    needs_take: bool,
    failed: bool,
}

impl Decoder {
    pub fn new(framing: Framing) -> Self {
        Self::with_limit(framing, LOGICAL_BYTES)
    }

    /// A logical subchannel may admit smaller messages than its parent socket.
    pub fn with_limit(framing: Framing, limit: usize) -> Self {
        Self {
            framing,
            limit: limit.min(LOGICAL_BYTES),
            assembly: None,
            pending: None,
            needs_take: false,
            failed: false,
        }
    }

    pub fn push(&mut self, frame: Frame) -> Result<()> {
        ensure!(!self.failed, "frame decoder failed");
        ensure!(
            !self.needs_take,
            "take the previous frame before pushing another"
        );
        if let Err(error) = self.push_wire(frame) {
            self.failed = true;
            self.assembly = None;
            return Err(error);
        }
        self.needs_take = true;
        Ok(())
    }

    fn push_wire(&mut self, frame: Frame) -> Result<()> {
        ensure!(frame.len() <= LOGICAL_BYTES, "logical message too large");
        let Frame::Binary(bytes) = &frame else {
            return self.push_raw(frame);
        };
        if bytes.first() != Some(&OPCODE) {
            return self.push_raw(frame);
        }
        ensure!(
            bytes.len() > HEADER && bytes[1] == VERSION,
            "invalid frame envelope"
        );
        let kind = match bytes[2] {
            0 => Kind::Text,
            1 => Kind::Binary,
            _ => return Err(anyhow!("invalid frame kind")),
        };
        let flags = bytes[3];
        ensure!(flags & !(START | END | ENCODED) == 0, "invalid frame flags");
        let (start, end, encoded) = (flags & START != 0, flags & END != 0, flags & ENCODED != 0);
        ensure!(!encoded || self.framing.deflate, "unnegotiated frame codec");
        ensure!(
            (start && end && encoded) || self.framing.chunking,
            "unnegotiated frame chunking"
        );
        ensure!(start == self.assembly.is_none(), "invalid frame sequence");
        ensure!(
            bytes.len() - HEADER <= self.limit,
            "logical message too large"
        );
        if start && end {
            self.pending = Some(Pending::Envelope {
                kind,
                encoded,
                data: bytes.slice(HEADER..),
            });
            return Ok(());
        }
        if start {
            self.assembly = Some(Assembly {
                kind,
                encoded,
                data: Vec::new(),
            });
        }
        let assembly = self
            .assembly
            .as_mut()
            .ok_or_else(|| anyhow!("missing frame assembly"))?;
        ensure!(
            assembly.kind == kind && assembly.encoded == encoded,
            "frame kind or encoding changed"
        );
        append_bounded(&mut assembly.data, &bytes[HEADER..], self.limit)?;
        if end {
            let assembly = self.assembly.take().unwrap();
            self.pending = Some(Pending::Envelope {
                kind,
                encoded,
                data: assembly.data.into(),
            });
        }
        Ok(())
    }

    fn push_raw(&mut self, frame: Frame) -> Result<()> {
        ensure!(frame.len() <= self.limit, "logical message too large");
        ensure!(self.assembly.is_none(), "interrupted chunked message");
        self.pending = Some(Pending::Raw(frame));
        Ok(())
    }

    /// A dropped `take` future leaves pending bytes or the running job intact.
    pub async fn take(&mut self) -> Result<Option<Frame>> {
        ensure!(!self.failed, "frame decoder failed");
        if matches!(
            self.pending,
            Some(
                Pending::Envelope {
                    kind: Kind::Text,
                    ..
                } | Pending::Envelope { encoded: true, .. }
            )
        ) {
            let permit = CODEC_JOBS.acquire().await?;
            let Some(Pending::Envelope {
                kind,
                encoded,
                data,
            }) = self.pending.take()
            else {
                unreachable!()
            };
            let limit = self.limit;
            self.pending = Some(Pending::Job(tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let data = if encoded {
                    decompress(&data, limit)?
                } else {
                    data.into()
                };
                if kind == Kind::Text {
                    let mut text =
                        String::from_utf8(data).map_err(|_| anyhow!("invalid frame UTF-8"))?;
                    if text.starts_with('\u{feff}') {
                        text.drain(..3);
                    }
                    Ok(Frame::Text(text))
                } else {
                    Ok(Frame::Binary(data.into()))
                }
            })));
        }
        if let Some(Pending::Job(job)) = &mut self.pending {
            let result = job.await;
            self.pending = None;
            self.needs_take = false;
            let result = result
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            self.failed = result.is_err();
            return result.map(Some);
        }
        self.needs_take = false;
        Ok(match self.pending.take() {
            Some(Pending::Raw(frame)) => Some(frame),
            Some(Pending::Envelope { data, .. }) => Some(Frame::Binary(data)),
            Some(Pending::Job(_)) => unreachable!(),
            None => None,
        })
    }

    /// Require a message boundary before EOF or a plain text fast path.
    pub fn finish(&self) -> Result<()> {
        ensure!(!self.failed, "frame decoder failed");
        ensure!(self.assembly.is_none(), "truncated chunked message");
        ensure!(!self.needs_take, "frame delivery still pending");
        Ok(())
    }
}

fn append_bounded(out: &mut Vec<u8>, data: &[u8], limit: usize) -> Result<()> {
    let need = out.len() + data.len();
    ensure!(need <= limit, "logical message too large");
    if need > out.capacity() {
        let target = need.max(out.capacity().saturating_mul(2)).min(limit);
        out.reserve_exact(target - out.len());
    }
    out.extend_from_slice(data);
    Ok(())
}

fn routes_encoded(frame: &Frame) -> bool {
    let Frame::Binary(data) = frame else {
        return false;
    };
    if data.len() < 3 || data[0] != 0x30 {
        return false;
    }
    let id_len = usize::from(u16::from_be_bytes([data[1], data[2]]));
    if !(1..=256).contains(&id_len) || data.len() <= 3 + id_len + HEADER {
        return false;
    }
    let (id, payload) = data[3..].split_at(id_len);
    std::str::from_utf8(id).is_ok()
        && payload[0] == OPCODE
        && payload[1] == VERSION
        && payload[3] & ENCODED != 0
}

fn compress(data: &[u8]) -> Result<Option<Bytes>> {
    struct Limited {
        out: Vec<u8>,
        limit: usize,
    }
    impl Write for Limited {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            append_bounded(&mut self.out, data, self.limit)
                .map_err(|_| io::ErrorKind::WriteZero)?;
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut encoder = DeflateEncoder::new(
        Limited {
            out: Vec::new(),
            limit: data.len() - HEADER - 1,
        },
        Compression::new(4),
    );
    match encoder.write_all(data).and_then(|()| encoder.finish()) {
        Ok(result) => Ok(Some(result.out.into())),
        Err(error) if error.kind() == io::ErrorKind::WriteZero => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn decompress(data: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut codec = Decompress::new(false);
    let mut bytes = Vec::new();
    let mut buf = [0; 64 * 1024];
    loop {
        let (input, output) = (codec.total_in() as usize, codec.total_out() as usize);
        let status = codec.decompress(&data[input..], &mut buf, FlushDecompress::None)?;
        let (consumed, produced) = (
            codec.total_in() as usize,
            codec.total_out() as usize - output,
        );
        append_bounded(&mut bytes, &buf[..produced], limit)?;
        if status == Status::StreamEnd {
            ensure!(
                consumed == data.len(),
                "trailing bytes after deflate stream"
            );
            return Ok(bytes);
        }
        ensure!(
            consumed > input || produced != 0,
            "truncated deflate stream"
        );
    }
}
