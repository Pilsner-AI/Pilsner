//! Audio-level boundaries for contiguous mono 16 kHz PCM16 little-endian input.
use std::collections::VecDeque;

use anyhow::{Result, ensure};

const SAMPLE_RATE: usize = 16_000;
const SAMPLE_BYTES: usize = 2;
const WINDOW_MS: usize = 20;
const WINDOW_SAMPLES: usize = SAMPLE_RATE * WINDOW_MS / 1_000;
const WINDOW_BYTES: usize = WINDOW_SAMPLES * SAMPLE_BYTES;
const PREROLL_BYTES: usize = 10 * WINDOW_BYTES;
const START_WINDOWS: usize = 4;
const END_WINDOWS: usize = 33;
const MAX_TURN_BYTES: usize = 90 * SAMPLE_RATE * SAMPLE_BYTES;
const RMS_FLOOR: i64 = 500;
const SAMPLE_FLOOR: i64 = 400;
const MIN_ACTIVE_SAMPLES: usize = WINDOW_SAMPLES / 8;

pub(super) enum Event {
    Started,
    Finished(Vec<u8>),
}

#[derive(Default)]
pub(super) struct Detector {
    window: Vec<u8>,
    speech: Speech,
}

#[derive(Default)]
struct Speech {
    preroll: VecDeque<u8>,
    turn: Option<Vec<u8>>,
    voiced_windows: usize,
    quiet_windows: usize,
}

impl Detector {
    pub(super) fn push(&mut self, pcm: &[u8], last: bool) -> Result<Vec<Event>> {
        let result = self.push_inner(pcm, last);
        // A broken stream must not be joined to a subsequent valid utterance.
        if last || result.is_err() {
            *self = Self::default();
        }
        result
    }

    fn push_inner(&mut self, mut pcm: &[u8], last: bool) -> Result<Vec<Event>> {
        ensure!(
            pcm.len().is_multiple_of(SAMPLE_BYTES),
            "voice PCM has an incomplete sample"
        );
        ensure!(pcm.len() <= MAX_TURN_BYTES, "voice PCM chunk is too large");

        let mut events = Vec::new();
        while !pcm.is_empty() {
            let len = pcm.len().min(WINDOW_BYTES - self.window.len());
            self.speech.check_len(self.window.len() + len)?;
            self.window.extend_from_slice(&pcm[..len]);
            pcm = &pcm[len..];
            if self.window.len() == WINDOW_BYTES {
                events.extend(self.speech.analyze(&self.window));
                self.window.clear();
            }
        }

        if last && let Some(mut turn) = self.speech.turn.take() {
            turn.extend_from_slice(&self.window);
            events.push(Event::Finished(turn));
        }
        Ok(events)
    }
}

impl Speech {
    fn check_len(&self, extra: usize) -> Result<()> {
        ensure!(
            self.turn
                .as_ref()
                .is_none_or(|turn| turn.len() + extra <= MAX_TURN_BYTES),
            "voice turn exceeds the 90 second limit"
        );
        Ok(())
    }

    fn analyze(&mut self, window: &[u8]) -> Option<Event> {
        let voiced = is_voiced(window);
        if let Some(turn) = &mut self.turn {
            turn.extend_from_slice(window);
            self.quiet_windows = if voiced { 0 } else { self.quiet_windows + 1 };
            if self.quiet_windows == END_WINDOWS {
                self.quiet_windows = 0;
                return self.turn.take().map(Event::Finished);
            }
        } else {
            let trim = (self.preroll.len() + WINDOW_BYTES).saturating_sub(PREROLL_BYTES);
            self.preroll.drain(..trim);
            self.preroll.extend(window);
            self.voiced_windows = if voiced { self.voiced_windows + 1 } else { 0 };
            if self.voiced_windows == START_WINDOWS {
                self.voiced_windows = 0;
                self.turn = Some(std::mem::take(&mut self.preroll).into());
                return Some(Event::Started);
            }
        }
        None
    }
}

fn is_voiced(window: &[u8]) -> bool {
    let mut energy = 0;
    let mut active = 0;
    for sample in window.chunks_exact(SAMPLE_BYTES) {
        let sample = i64::from(i16::from_le_bytes([sample[0], sample[1]]));
        energy += sample * sample;
        active += usize::from(sample.abs() >= SAMPLE_FLOOR);
    }
    // An impulse can contribute substantial energy but too few active samples.
    energy >= RMS_FLOOR * RMS_FLOOR * WINDOW_SAMPLES as i64 && active >= MIN_ACTIVE_SAMPLES
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(sample: i16, windows: usize) -> Vec<u8> {
        sample.to_le_bytes().repeat(windows * WINDOW_SAMPLES)
    }

    fn finished(events: &[Event]) -> &[u8] {
        let [Event::Finished(pcm)] = events else {
            panic!("expected one finished turn");
        };
        pcm
    }

    #[test]
    fn ignores_quiet_audio_and_repeated_full_scale_impulses() {
        let mut detector = Detector::default();
        assert!(detector.push(&pcm(399, 40), false).unwrap().is_empty());
        let mut clip = pcm(0, 1);
        clip[..2].copy_from_slice(&i16::MIN.to_le_bytes());
        assert!(detector.push(&clip.repeat(40), true).unwrap().is_empty());
    }

    #[test]
    fn onset_requires_consecutive_voiced_windows_and_keeps_bounded_preroll() {
        let mut detector = Detector::default();
        assert!(detector.push(&pcm(25, 15), false).unwrap().is_empty());
        assert!(detector.push(&pcm(1_200, 3), false).unwrap().is_empty());
        assert!(detector.push(&pcm(31, 1), false).unwrap().is_empty());
        assert!(detector.push(&pcm(-1_200, 3), false).unwrap().is_empty());
        assert!(matches!(
            detector.push(&pcm(-1_200, 1), false).unwrap().as_slice(),
            [Event::Started]
        ));
        let events = detector.push(&[], true).unwrap();
        assert_eq!(
            finished(&events),
            [pcm(25, 2), pcm(1_200, 3), pcm(31, 1), pcm(-1_200, 4)].concat()
        );
    }

    #[test]
    fn quiet_must_be_sustained_before_commit() {
        let mut detector = Detector::default();
        detector.push(&pcm(1_200, 4), false).unwrap();
        assert!(detector.push(&pcm(0, 32), false).unwrap().is_empty());
        assert!(detector.push(&pcm(1_200, 1), false).unwrap().is_empty());
        assert!(detector.push(&pcm(0, 32), false).unwrap().is_empty());
        assert_eq!(
            finished(&detector.push(&pcm(0, 1), false).unwrap()),
            [pcm(1_200, 4), pcm(0, 32), pcm(1_200, 1), pcm(0, 33)].concat()
        );
        assert!(detector.push(&[], true).unwrap().is_empty());
    }

    #[test]
    fn handles_two_turns_and_preserves_even_chunk_boundaries() {
        let first = [pcm(55, 4), pcm(1_200, 5), pcm(0, 33)].concat();
        let second = [pcm(65, 3), pcm(-1_500, 6), pcm(0, 33)].concat();
        let input = [&first[..], &second[..]].concat();
        for chunk_bytes in [2, 938, input.len()] {
            let mut detector = Detector::default();
            let mut events = Vec::new();
            for chunk in input.chunks(chunk_bytes) {
                events.extend(detector.push(chunk, false).unwrap());
            }
            let [
                Event::Started,
                Event::Finished(a),
                Event::Started,
                Event::Finished(b),
            ] = events.as_slice()
            else {
                panic!("expected two ordered turns");
            };
            assert_eq!(a, &first);
            assert_eq!(b, &second);
        }
    }

    #[test]
    fn last_flushes_confirmed_audio_and_discards_unconfirmed_audio() {
        let mut detector = Detector::default();
        assert!(detector.push(&pcm(1_200, 3), true).unwrap().is_empty());
        assert!(detector.push(&pcm(1_200, 3), false).unwrap().is_empty());
        let tail = &pcm(500, 1)[..48];
        let events = detector
            .push(&[&pcm(1_200, 1)[..], tail].concat(), true)
            .unwrap();
        let [Event::Started, Event::Finished(audio)] = events.as_slice() else {
            panic!("expected a confirmed turn with a partial final window");
        };
        assert_eq!(audio, &[&pcm(1_200, 4)[..], tail].concat());
        assert!(detector.push(&[], true).unwrap().is_empty());
    }

    #[test]
    fn malformed_samples_reset_an_active_turn() {
        let mut detector = Detector::default();
        detector.push(&pcm(1_200, 4), false).unwrap();
        assert!(detector.push(&[0], false).is_err());
        assert!(detector.push(&[], true).unwrap().is_empty());
        assert!(matches!(
            detector.push(&pcm(1_200, 4), false).unwrap().as_slice(),
            [Event::Started]
        ));
    }

    #[test]
    fn enforces_turn_and_chunk_limits_without_finishing_truncated_audio() {
        let mut detector = Detector::default();
        let maximum = pcm(1_200, MAX_TURN_BYTES / WINDOW_BYTES);
        assert!(matches!(
            detector.push(&maximum, false).unwrap().as_slice(),
            [Event::Started]
        ));
        assert_eq!(
            finished(&detector.push(&[], true).unwrap()).len(),
            MAX_TURN_BYTES
        );
        detector.push(&maximum, false).unwrap();
        assert!(detector.push(&[0, 0], true).is_err());
        assert!(detector.push(&[], true).unwrap().is_empty());
        assert!(detector.push(&vec![0; MAX_TURN_BYTES + 2], true).is_err());
        assert!(matches!(
            detector.push(&pcm(1_200, 4), false).unwrap().as_slice(),
            [Event::Started]
        ));
    }
}
