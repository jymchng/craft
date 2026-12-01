//! WebSocket framing: one text frame carries one JSON-RPC message.

use std::io;

use async_trait::async_trait;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};

use crate::connection::{CloseReason, FrameReader, FrameWriter, ReadEvent};

/// Splits a WebSocket into the supervisor's reader and writer.
pub(crate) fn split(socket: WebSocket) -> (WsReader, WsWriter) {
    let (sink, stream) = socket.split();
    (WsReader { stream }, WsWriter { sink })
}

pub(crate) struct WsReader {
    stream: SplitStream<WebSocket>,
}

pub(crate) struct WsWriter {
    sink: SplitSink<WebSocket, Message>,
}

#[async_trait]
impl FrameReader for WsReader {
    async fn next(&mut self) -> ReadEvent {
        match self.stream.next().await {
            None | Some(Ok(Message::Close(_))) => ReadEvent::Closed,
            Some(Ok(Message::Text(t))) => ReadEvent::Text(t.as_str().to_owned()),
            Some(Ok(Message::Binary(_))) => ReadEvent::Binary,
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => ReadEvent::Activity,
            Some(Err(e)) => {
                let text = e.to_string();
                if text.contains("too long") || text.contains("limit") || text.contains("apacity") {
                    ReadEvent::TooLarge
                } else {
                    ReadEvent::Failed(text)
                }
            }
        }
    }
}

#[async_trait]
impl FrameWriter for WsWriter {
    async fn write(&mut self, text: String) -> io::Result<()> {
        self.sink
            .send(Message::Text(text.into()))
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::BrokenPipe, e.to_string()))
    }

    async fn close(&mut self, reason: &CloseReason) {
        let frame = CloseFrame {
            code: reason.websocket_code(),
            reason: reason.text().chars().take(100).collect::<String>().into(),
        };
        let _ = self.sink.send(Message::Close(Some(frame))).await;
        let _ = self.sink.close().await;
    }
}
