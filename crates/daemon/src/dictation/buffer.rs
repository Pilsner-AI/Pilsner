use std::collections::{BTreeMap, btree_map::Entry};

use anyhow::{Result, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

const MAX_STREAM_BYTES: usize = 16 * 1024 * 1024;
const MAX_CHUNK_BYTES: usize = 256 * 1024;
const MAX_CHUNK_BASE64_BYTES: usize = MAX_CHUNK_BYTES.div_ceil(3) * 4;
const MAX_SEGMENTS: u32 = 16_384;
const MAX_REORDER_DISTANCE: u32 = 256;
const SILENCE_PEAK: u16 = 300;
const PCM_SAMPLE_BYTES: usize = 2;
const MIN_PARTIAL_ADVANCE_SECS: usize = 2;
const MAX_PARTIAL_SECS: usize = 30;

pub(crate) struct Buffer {
    rate: u32,
    segments: BTreeMap<u32, Box<[u8]>>,
    total_bytes: usize,
    next_seq: u32,
    contiguous_bytes: usize,
    contiguous_audible: bool,
    partial_bytes: usize,
    final_seq: Option<u32>,
}

impl Buffer {
    pub(crate) fn new(format: &str) -> Result<Self> {
        Ok(Self {
            rate: pcm_rate(format)?,
            segments: BTreeMap::new(),
            total_bytes: 0,
            next_seq: 0,
            contiguous_bytes: 0,
            contiguous_audible: false,
            partial_bytes: 0,
            final_seq: None,
        })
    }

    pub(crate) fn push(&mut self, seq: u32, format: &str, audio: &str) -> Result<i64> {
        ensure!(
            pcm_rate(format)? == self.rate,
            "dictation chunk format changed"
        );
        ensure!(seq < MAX_SEGMENTS, "dictation segment limit exceeded");
        ensure!(
            self.final_seq.is_none_or(|final_seq| seq <= final_seq),
            "dictation chunk follows the final sequence"
        );
        ensure!(
            seq <= self.next_seq + MAX_REORDER_DISTANCE,
            "dictation chunk exceeds the reorder window"
        );
        ensure!(
            audio.len() <= MAX_CHUNK_BASE64_BYTES,
            "dictation chunk is too large"
        );
        let pcm = STANDARD
            .decode(audio)
            .map_err(|_| anyhow::anyhow!("invalid dictation base64"))?;
        ensure!(pcm.len() <= MAX_CHUNK_BYTES, "dictation chunk is too large");
        ensure!(
            pcm.len().is_multiple_of(PCM_SAMPLE_BYTES),
            "dictation chunk has an incomplete sample"
        );

        // Keep the first valid payload for each sequence.
        if let Entry::Vacant(segment) = self.segments.entry(seq) {
            ensure!(
                self.total_bytes + pcm.len() <= MAX_STREAM_BYTES,
                "dictation audio limit exceeded"
            );
            self.total_bytes += pcm.len();
            segment.insert(pcm.into_boxed_slice());
            // Each segment contributes once, when it joins the ordered prefix.
            while let Some(pcm) = self.segments.get(&self.next_seq) {
                self.contiguous_bytes += pcm.len();
                self.contiguous_audible = self.contiguous_audible || has_audible_sample(pcm);
                self.next_seq += 1;
            }
        }
        Ok(i64::from(self.next_seq) - 1)
    }

    pub(crate) fn partial(&mut self) -> Option<(u32, Vec<u8>)> {
        let bytes_per_second = self.rate as usize * PCM_SAMPLE_BYTES;
        if self.final_seq.is_some()
            || !self.contiguous_audible
            || self.contiguous_bytes > bytes_per_second * MAX_PARTIAL_SECS
            || self.contiguous_bytes - self.partial_bytes
                < bytes_per_second * MIN_PARTIAL_ADVANCE_SECS
        {
            return None;
        }
        let mut pcm = Vec::with_capacity(self.contiguous_bytes);
        for (_, segment) in self.segments.range(..self.next_seq) {
            pcm.extend_from_slice(segment);
        }
        self.partial_bytes = self.contiguous_bytes;
        Some((self.rate, pcm))
    }

    pub(crate) fn finish(&mut self, final_seq: u32) -> Result<()> {
        ensure!(final_seq < MAX_SEGMENTS, "dictation segment limit exceeded");
        if let Some(prior) = self.final_seq {
            ensure!(prior == final_seq, "dictation final sequence changed");
            return Ok(());
        }
        ensure!(self.total_bytes != 0, "dictation has no audio");
        ensure!(
            self.segments
                .last_key_value()
                .is_none_or(|(&seq, _)| seq <= final_seq),
            "dictation final sequence precedes received audio"
        );
        self.final_seq = Some(final_seq);
        Ok(())
    }

    pub(crate) fn ready(&self) -> bool {
        self.final_seq.is_some_and(|seq| self.next_seq == seq + 1)
    }

    pub(crate) fn into_pcm(self) -> Result<(u32, Vec<u8>)> {
        ensure!(self.ready(), "dictation audio is incomplete");
        if !self.contiguous_audible {
            return Ok((self.rate, Vec::new()));
        }
        let mut pcm = Vec::with_capacity(self.total_bytes);
        for segment in self.segments.into_values() {
            pcm.extend_from_slice(&segment);
        }
        Ok((self.rate, pcm))
    }
}

fn has_audible_sample(pcm: &[u8]) -> bool {
    pcm.as_chunks::<PCM_SAMPLE_BYTES>()
        .0
        .iter()
        .any(|&sample| i16::from_le_bytes(sample).unsigned_abs() >= SILENCE_PEAK)
}

fn pcm_rate(format: &str) -> Result<u32> {
    ensure!(
        format.len() <= 128 && format.is_ascii(),
        "invalid dictation audio format"
    );
    let mut fields = format.split(';');
    ensure!(
        fields
            .next()
            .is_some_and(|media| media.trim().eq_ignore_ascii_case("audio/pcm")),
        "dictation requires PCM16 audio"
    );
    let mut rate = None;
    let mut bits = false;
    let mut channels = false;
    for field in fields {
        let Some((key, value)) = field.split_once('=') else {
            bail!("invalid dictation audio format");
        };
        let (key, value) = (key.trim(), value.trim());
        if key.eq_ignore_ascii_case("rate") && rate.is_none() {
            rate = value.parse::<u32>().ok().filter(|rate| {
                (8_000..=48_000).contains(rate) && value.bytes().all(|b| b.is_ascii_digit())
            });
            ensure!(rate.is_some(), "unsupported dictation sample rate");
        } else if key.eq_ignore_ascii_case("bits") && !bits && value == "16" {
            bits = true;
        } else if key.eq_ignore_ascii_case("channels") && !channels && value == "1" {
            channels = true;
        } else {
            bail!("dictation requires mono PCM16 audio");
        }
    }
    rate.ok_or_else(|| anyhow::anyhow!("dictation audio format requires a sample rate"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: &str = "audio/pcm;rate=16000;bits=16";

    fn chunk(value: i16) -> String {
        STANDARD.encode(value.to_le_bytes())
    }

    fn samples(value: i16, count: usize) -> Vec<u8> {
        value.to_le_bytes().repeat(count)
    }

    #[test]
    fn snapshots_only_new_contiguous_audio_in_sequence_order() {
        let mut buffer = Buffer::new(FORMAT).unwrap();
        let first = samples(600, 16_000);
        let second = samples(-500, 16_000);
        let second_encoded = STANDARD.encode(&second);
        let pending = samples(400, 24_000);
        let last = samples(-300, 8_000);

        assert_eq!(buffer.push(2, FORMAT, &second_encoded).unwrap(), -1);
        assert_eq!(
            buffer.push(3, FORMAT, &STANDARD.encode(&pending)).unwrap(),
            -1
        );
        assert!(buffer.partial().is_none());
        assert_eq!(buffer.push(0, FORMAT, &STANDARD.encode(&first)).unwrap(), 0);
        assert!(buffer.partial().is_none());

        // Closing the gap automatically counts the already received segments.
        assert_eq!(buffer.push(1, FORMAT, "").unwrap(), 3);
        let mut expected = [first, second, pending].concat();
        assert_eq!(buffer.partial(), Some((16_000, expected.clone())));
        assert!(buffer.partial().is_none());
        assert_eq!(buffer.push(2, FORMAT, &chunk(900)).unwrap(), 3);
        assert!(buffer.partial().is_none());
        buffer.push(4, FORMAT, &STANDARD.encode(&last)).unwrap();
        assert!(buffer.partial().is_none());
        let advance = samples(700, 24_000);
        buffer.push(5, FORMAT, &STANDARD.encode(&advance)).unwrap();
        expected.extend_from_slice(&last);
        expected.extend_from_slice(&advance);
        assert_eq!(buffer.partial(), Some((16_000, expected.clone())));

        buffer.finish(6).unwrap();
        assert!(!buffer.ready());
        let after_finish = samples(700, 32_000);
        buffer
            .push(6, FORMAT, &STANDARD.encode(&after_finish))
            .unwrap();
        assert!(buffer.ready());
        assert!(buffer.partial().is_none());
        expected.extend_from_slice(&after_finish);
        assert_eq!(buffer.into_pcm().unwrap(), (16_000, expected));
    }

    #[test]
    fn snapshots_wait_for_audible_content_within_the_prefix() {
        let mut buffer = Buffer::new(FORMAT).unwrap();
        let quiet = samples(-299, 32_000);
        buffer.push(0, FORMAT, &STANDARD.encode(&quiet)).unwrap();
        assert!(buffer.partial().is_none());
        buffer.push(2, FORMAT, &chunk(i16::MIN)).unwrap();
        assert!(buffer.partial().is_none());
        buffer.push(1, FORMAT, "").unwrap();
        assert_eq!(
            buffer.partial(),
            Some((16_000, [quiet, i16::MIN.to_le_bytes().to_vec()].concat()))
        );
    }

    #[test]
    fn scales_snapshot_interval_to_sample_rate() {
        for rate in [8_000, 48_000] {
            let format = format!("audio/pcm;rate={rate}");
            let mut buffer = Buffer::new(&format).unwrap();
            let mut pcm = samples(300, 2 * rate - 1);
            buffer.push(0, &format, &STANDARD.encode(&pcm)).unwrap();
            assert!(buffer.partial().is_none(), "{rate}");
            buffer.push(1, &format, &chunk(300)).unwrap();
            pcm.extend_from_slice(&300i16.to_le_bytes());
            assert_eq!(buffer.partial(), Some((rate as u32, pcm)));
        }
    }

    #[test]
    fn caps_partial_snapshots_without_capping_the_final_audio() {
        let mut buffer = Buffer::new(FORMAT).unwrap();
        let part = samples(300, 32_000);
        let encoded = STANDARD.encode(&part);
        for seq in 0..15 {
            buffer.push(seq, FORMAT, &encoded).unwrap();
        }
        assert_eq!(buffer.partial(), Some((16_000, part.repeat(15))));
        buffer.push(15, FORMAT, &encoded).unwrap();
        assert!(buffer.partial().is_none());
        buffer.finish(15).unwrap();
        assert_eq!(buffer.into_pcm().unwrap(), (16_000, part.repeat(16)));
    }

    #[test]
    fn acknowledges_contiguous_audio_and_finishes_after_retransmit() {
        let mut buffer = Buffer::new(FORMAT).unwrap();
        assert_eq!(buffer.push(2, FORMAT, &chunk(600)).unwrap(), -1);
        assert_eq!(buffer.push(2, FORMAT, &chunk(600)).unwrap(), -1);
        buffer.finish(2).unwrap();
        buffer.finish(2).unwrap();
        assert!(!buffer.ready());
        assert_eq!(buffer.push(0, FORMAT, &chunk(300)).unwrap(), 0);
        assert_eq!(buffer.push(0, FORMAT, &chunk(300)).unwrap(), 0);
        assert_eq!(buffer.push(1, FORMAT, &chunk(-400)).unwrap(), 2);
        assert!(buffer.ready());

        let (rate, pcm) = buffer.into_pcm().unwrap();
        assert_eq!(rate, 16_000);
        assert_eq!(pcm, [300i16, -400, 600].map(i16::to_le_bytes).concat());
    }

    #[test]
    fn rejects_invalid_finish_and_does_not_accept_audio_beyond_it() {
        let mut buffer = Buffer::new(FORMAT).unwrap();
        assert!(buffer.finish(0).is_err());
        buffer.push(0, FORMAT, "").unwrap();
        assert!(buffer.finish(0).is_err());
        buffer.push(2, FORMAT, &chunk(300)).unwrap();
        assert!(buffer.finish(1).is_err());
        assert!(buffer.finish(MAX_SEGMENTS).is_err());
        buffer.finish(2).unwrap();
        assert!(buffer.finish(3).is_err());
        assert!(buffer.push(3, FORMAT, &chunk(300)).is_err());
        assert!(buffer.into_pcm().is_err());
    }

    #[test]
    fn validates_pcm_format_and_chunk_encoding() {
        for format in [
            "audio/pcm;rate=8000",
            "AUDIO/PCM; BITS = 16; channels=1; rate=48000",
        ] {
            assert!(Buffer::new(format).is_ok());
        }
        for format in [
            "audio/wav;rate=16000",
            "audio/pcm",
            "audio/pcm;rate=7999",
            "audio/pcm;rate=48001",
            "audio/pcm;rate=16000;rate=16000",
            "audio/pcm;rate=16000;bits=8",
            "audio/pcm;rate=16000;channels=2",
        ] {
            assert!(Buffer::new(format).is_err(), "{format}");
        }

        let mut buffer = Buffer::new(FORMAT).unwrap();
        assert!(buffer.push(0, "audio/pcm;rate=8000", &chunk(300)).is_err());
        assert!(buffer.push(0, FORMAT, "private-audio").is_err());
        assert!(buffer.push(0, FORMAT, "AA==").is_err());
        assert!(buffer.push(0, FORMAT, &chunk(300)).is_ok());
        let error = buffer.push(0, FORMAT, "private-audio").unwrap_err();
        assert!(!error.to_string().contains("private-audio"));
    }

    #[test]
    fn detects_silence_without_losing_loud_negative_samples() {
        for (sample, audible) in [(-299, false), (299, false), (-300, true), (i16::MIN, true)] {
            let mut buffer = Buffer::new(FORMAT).unwrap();
            buffer.push(0, FORMAT, &chunk(sample)).unwrap();
            buffer.finish(0).unwrap();
            let (_, pcm) = buffer.into_pcm().unwrap();
            if audible {
                assert_eq!(pcm, sample.to_le_bytes());
            } else {
                assert!(pcm.is_empty());
            }
        }
    }

    #[test]
    fn bounds_chunk_size_window_and_pending_audio() {
        let mut buffer = Buffer::new(FORMAT).unwrap();
        let large = STANDARD.encode(vec![0; MAX_CHUNK_BYTES]);
        let too_large = STANDARD.encode(vec![0; MAX_CHUNK_BYTES + 2]);
        assert!(buffer.push(0, FORMAT, &too_large).is_err());
        assert!(
            buffer
                .push(MAX_REORDER_DISTANCE + 1, FORMAT, &large)
                .is_err()
        );
        assert!(buffer.push(u32::MAX, FORMAT, &large).is_err());

        let full = (MAX_STREAM_BYTES / MAX_CHUNK_BYTES) as u32;
        for seq in 1..=full {
            assert_eq!(buffer.push(seq, FORMAT, &large).unwrap(), -1);
        }
        assert_eq!(buffer.push(full, FORMAT, &large).unwrap(), -1);
        assert!(buffer.push(0, FORMAT, &chunk(300)).is_err());
        assert_eq!(buffer.push(0, FORMAT, "").unwrap(), i64::from(full));
        buffer.finish(full).unwrap();
        assert!(buffer.ready());
    }

    #[test]
    fn bounds_segment_count_even_for_empty_chunks() {
        let mut buffer = Buffer::new(FORMAT).unwrap();
        for seq in 0..MAX_SEGMENTS - 1 {
            assert_eq!(buffer.push(seq, FORMAT, "").unwrap(), i64::from(seq));
        }
        assert_eq!(
            buffer.push(MAX_SEGMENTS - 1, FORMAT, &chunk(300)).unwrap(),
            i64::from(MAX_SEGMENTS - 1)
        );
        assert!(buffer.push(MAX_SEGMENTS, FORMAT, "").is_err());
        buffer.finish(MAX_SEGMENTS - 1).unwrap();
        assert!(buffer.ready());
    }
}
