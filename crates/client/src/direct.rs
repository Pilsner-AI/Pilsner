use crate::{Direct, hello::transport_error};
use anyhow::{Result, ensure};
use futures_util::{SinkExt, StreamExt};
use pilsner_frame_transport::{Decoder, Frame, Framing};
use tokio_tungstenite::tungstenite::Message;

pub(crate) struct Session {
    ws: Direct,
    framing: Framing,
    decoder: Decoder,
    unusable: bool,
}

impl Session {
    pub(crate) fn new(ws: Direct, framing: Framing) -> Self {
        Self {
            ws,
            framing,
            decoder: Decoder::new(framing),
            unusable: false,
        }
    }

    pub(crate) async fn send(&mut self, frame: Frame) -> Result<()> {
        self.check_usable()?;
        let frames = self.framing.encode(frame).await?;
        // Once admitted to the socket, cancellation or a write error can leave
        // part of a logical message on the wire. Require a new connection.
        self.unusable = true;
        for frame in frames {
            let message = match frame {
                Frame::Text(text) => Message::Text(text.into()),
                Frame::Binary(bytes) => Message::Binary(bytes),
            };
            self.ws.send(message).await.map_err(transport_error)?;
        }
        self.unusable = false;
        Ok(())
    }

    pub(crate) async fn receive(&mut self) -> Result<Frame> {
        self.check_usable()?;
        let result = self.read_next().await;
        if result.is_err() {
            self.unusable = true;
        }
        result
    }

    async fn read_next(&mut self) -> Result<Frame> {
        loop {
            // A previous read may have been cancelled while awaiting a decode.
            if let Some(frame) = self.decoder.take().await? {
                return Ok(frame);
            }
            let Some(message) = self.ws.next().await else {
                break;
            };
            let frame = match message.map_err(transport_error)? {
                Message::Text(text) => Frame::Text(text.to_string()),
                Message::Binary(bytes) => Frame::Binary(bytes),
                Message::Ping(_) => {
                    self.ws.flush().await.map_err(transport_error)?;
                    continue;
                }
                Message::Close(_) => break,
                _ => continue,
            };
            if !self.framing.chunking && !self.framing.deflate {
                return Ok(frame);
            }
            self.decoder.push(frame)?;
        }
        self.decoder.finish()?;
        anyhow::bail!("host disconnected")
    }

    fn check_usable(&self) -> Result<()> {
        ensure!(
            !self.unusable,
            "WebSocket session is no longer usable; reconnect before retrying"
        );
        Ok(())
    }

    pub(crate) async fn close(&mut self) -> Result<()> {
        self.ws.close(None).await.map_err(transport_error)?;
        Ok(())
    }
}
