//! A physical socket owns its framing, partial input and pending decode.
use anyhow::{Result, ensure};
use axum::extract::ws::{Message, WebSocket as RawSocket};
use futures_util::{FutureExt, SinkExt};
use pilsner_frame_transport::{Decoder, Frame, Framing};
use serde_json::Value;

pub(crate) struct WebSocket {
    raw: RawSocket,
    framing: Framing,
    decoder: Option<Decoder>,
    buffered: Option<Result<Message>>,
    pub(super) waiting_status: bool,
    pub(super) reasoning_merge: bool,
    pub(super) provider_requests: bool,
}

pub(super) fn client_framing(capabilities: &Value) -> Framing {
    Framing {
        chunking: capabilities["binary_chunking_v1"] == true,
        deflate: capabilities["frame_codecs"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == "deflate-raw")),
    }
}

impl WebSocket {
    pub(super) fn new(raw: RawSocket) -> Self {
        Self {
            raw,
            framing: Framing::default(),
            decoder: None,
            buffered: None,
            waiting_status: false,
            reasoning_merge: false,
            provider_requests: false,
        }
    }

    pub(super) fn protocol(&self) -> Option<&axum::http::HeaderValue> {
        self.raw.protocol()
    }

    // Activate only after the unframed server_info has been flushed.
    pub(super) fn negotiate(&mut self, capabilities: &Value) {
        self.waiting_status = capabilities["workspace_waiting_status"] == true;
        self.reasoning_merge = capabilities["reasoning_merge_enum"] == true;
        self.framing = client_framing(capabilities);
        self.decoder = Some(Decoder::new(self.framing));
    }

    pub(super) async fn send_text(&mut self, text: String) -> Result<()> {
        self.write(Frame::Text(text)).await
    }

    pub(crate) async fn send(&mut self, message: Message) -> Result<()> {
        match message {
            Message::Text(text) => self.send_text(text.to_string()).await,
            Message::Binary(bytes) => self.write(Frame::Binary(bytes)).await,
            control => Ok(self.raw.send(control).await?),
        }
    }

    async fn write(&mut self, frame: Frame) -> Result<()> {
        ensure!(frame.len() <= 64 * 1024 * 1024, "response too large");
        for part in self.framing.encode(frame).await? {
            self.raw.send(message(part)).await?;
        }
        Ok(())
    }

    pub(super) async fn flush(&mut self) -> Result<()> {
        Ok(self.raw.flush().await?)
    }

    pub(crate) async fn recv(&mut self) -> Option<Result<Message>> {
        if let Some(next) = self.buffered.take() {
            return Some(next);
        }
        let Some(decoder) = &mut self.decoder else {
            return self
                .raw
                .recv()
                .await
                .map(|result| result.map_err(Into::into));
        };
        loop {
            // The session select can drop this future during decompression.
            // Finish the same logical message before polling another read.
            match decoder.take().await {
                Ok(Some(frame)) => return Some(Ok(message(frame))),
                Ok(None) => {}
                Err(error) => return Some(Err(error)),
            }
            let frame = match self.raw.recv().await?.ok()? {
                // Axum already validated the UTF-8. Do not copy ordinary
                // JSON into another buffer just to check the boundary.
                text @ Message::Text(_) => return Some(decoder.finish().map(|()| text)),
                Message::Binary(bytes) => Frame::Binary(bytes),
                control => return Some(Ok(control)),
            };
            if let Err(error) = decoder.push(frame) {
                return Some(Err(error));
            }
        }
    }

    // Never delay the first key. Drain only adjacent, already decoded printable
    // input for this PTY. Resize, mouse, control keys and other requests are
    // ordering barriers and must go back through the main session loop.
    pub(super) fn input_burst(
        &mut self,
        first: &Value,
        allowed: impl Fn(&Value) -> bool,
    ) -> Option<Value> {
        let (id, first_text) = printable_input(first)?;
        let mut combined = None;
        for _ in 1..64 {
            let Some(Some(next)) = self.recv().now_or_never() else {
                break;
            };
            let extra = match &next {
                Ok(Message::Text(text)) if text.len() <= 1024 => {
                    serde_json::from_str::<Value>(text).ok()
                }
                _ => None,
            };
            if let Some(envelope) = extra
                && envelope["type"] == "session"
                && let Some((target, text)) = printable_input(&envelope["message"])
                && target == id
                && allowed(&envelope["message"])
            {
                combined
                    .get_or_insert_with(|| first_text.to_owned())
                    .push_str(text);
            } else {
                self.buffered = Some(next);
                break;
            }
        }
        combined.map(|data| {
            let mut input = first.clone();
            input["message"]["data"] = Value::String(data);
            input
        })
    }
}

fn printable_input(message: &Value) -> Option<(&str, &str)> {
    if message["type"] != "terminal_input"
        || message.as_object()?.len() != 3
        || message["message"]["type"] != "input"
        || message["message"].as_object()?.len() != 2
    {
        return None;
    }
    let id = message["terminalId"].as_str()?;
    let text = message["message"]["data"].as_str()?;
    (!id.is_empty() && (1..=64).contains(&text.len()) && !text.chars().any(char::is_control))
        .then_some((id, text))
}

fn message(frame: Frame) -> Message {
    match frame {
        Frame::Text(text) => Message::Text(text.into()),
        Frame::Binary(bytes) => Message::Binary(bytes),
    }
}
