//! A physical socket owns its framing, partial input and pending decode.
use anyhow::{Result, ensure};
use axum::extract::ws::{Message, WebSocket as RawSocket};
use futures_util::SinkExt;
use pilsner_frame_transport::{Decoder, Frame, Framing};
use serde_json::Value;

pub(super) struct WebSocket {
    raw: RawSocket,
    framing: Framing,
    decoder: Option<Decoder>,
    pub(super) waiting_status: bool,
    pub(super) reasoning_merge: bool,
}

impl WebSocket {
    pub(super) fn new(raw: RawSocket) -> Self {
        Self {
            raw,
            framing: Framing::default(),
            decoder: None,
            waiting_status: false,
            reasoning_merge: false,
        }
    }

    pub(super) fn protocol(&self) -> Option<&axum::http::HeaderValue> {
        self.raw.protocol()
    }

    // Activate only after the unframed server_info has been flushed.
    pub(super) fn negotiate(&mut self, capabilities: &Value) {
        self.waiting_status = capabilities["workspace_waiting_status"] == true;
        self.reasoning_merge = capabilities["reasoning_merge_enum"] == true;
        self.framing = Framing {
            chunking: capabilities["binary_chunking_v1"] == true,
            deflate: capabilities["frame_codecs"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == "deflate-raw")),
        };
        self.decoder = Some(Decoder::new(self.framing));
    }

    pub(super) async fn send_text(&mut self, text: String) -> Result<()> {
        self.write(Frame::Text(text)).await
    }

    pub(super) async fn send(&mut self, message: Message) -> Result<()> {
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

    pub(super) async fn recv(&mut self) -> Option<Result<Message>> {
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
}

fn message(frame: Frame) -> Message {
    match frame {
        Frame::Text(text) => Message::Text(text.into()),
        Frame::Binary(bytes) => Message::Binary(bytes),
    }
}
