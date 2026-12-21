//! Drain only consecutive, already-buffered text. Leave all boundaries on the stream.
use super::{ProviderEvent, RuntimeEvent, mpsc};

const MAX_DELTAS: usize = 16;
const MAX_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct ReadyDeltas {
    next: Option<RuntimeEvent>,
}

impl ReadyDeltas {
    pub(super) async fn recv(
        &mut self,
        events: &mut mpsc::Receiver<RuntimeEvent>,
    ) -> Option<RuntimeEvent> {
        if let Some(next) = self.next.take() {
            return Some(next);
        }
        events.recv().await
    }

    pub(super) fn drain(
        &mut self,
        events: &mut mpsc::Receiver<RuntimeEvent>,
        turn: u64,
        first: &ProviderEvent,
    ) -> Vec<ProviderEvent> {
        let Some(mut bytes) = delta_bytes(first) else {
            return Vec::new();
        };
        let mut extra = Vec::new();
        while extra.len() + 1 < MAX_DELTAS && bytes < MAX_BYTES {
            let Ok(next) = events.try_recv() else { break };
            match next {
                RuntimeEvent::Provider { id, event }
                    if id == turn
                        && delta_bytes(&event).is_some_and(|size| size <= MAX_BYTES - bytes) =>
                {
                    bytes += delta_bytes(&event).expect("checked delta");
                    extra.push(event);
                }
                boundary => {
                    self.next = Some(boundary);
                    break;
                }
            }
        }
        extra
    }
}

fn delta_bytes(event: &ProviderEvent) -> Option<usize> {
    match event {
        ProviderEvent::TextDelta { text } | ProviderEvent::ReasoningDelta { text } => {
            Some(text.len())
        }
        _ => None,
    }
}
