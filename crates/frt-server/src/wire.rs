//! Length-prefixed QUIC stream framing for `ALPN frt/box/1`.
//!
//! Checks outer length bounds (`MAX_WIRE_REQUEST_BYTES` / `MAX_WIRE_RESPONSE_BYTES`) BEFORE
//! allocating any payload buffer so a hostile peer cannot trigger an OOM allocation with a
//! bogus 4-byte length prefix.

use std::fmt;

use frt_box::message::{MAX_WIRE_REQUEST_BYTES, MAX_WIRE_RESPONSE_BYTES};
use frt_box::{Malformed, Request, Response, SpaceTag};
use iroh::endpoint::{RecvStream, SendStream};

#[derive(Debug)]
pub enum FrameError {
    Io(String),
    Empty,
    TooLarge(usize),
    Malformed(Malformed),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Io(msg) => write!(f, "stream I/O error: {msg}"),
            FrameError::Empty => write!(f, "empty frame (length 0)"),
            FrameError::TooLarge(n) => write!(f, "frame length {n} exceeds protocol maximum"),
            FrameError::Malformed(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FrameError {}

async fn read_exact(recv: &mut RecvStream, bytes: &mut [u8]) -> Result<(), FrameError> {
    let read = recv.read_exact(bytes).await;
    read.map_err(|e| FrameError::Io(e.to_string()))
}

async fn read_length(recv: &mut RecvStream, max_bytes: usize) -> Result<usize, FrameError> {
    let mut len_buf = [0u8; 4];
    read_exact(recv, &mut len_buf).await?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 {
        return Err(FrameError::Empty);
    }
    if len > max_bytes {
        return Err(FrameError::TooLarge(len));
    }
    Ok(len)
}

async fn write_framed(send: &mut SendStream, bytes: &[u8]) -> Result<(), FrameError> {
    let len = u32::try_from(bytes.len()).map_err(|_| FrameError::TooLarge(bytes.len()))?;
    send.write_all(&len.to_le_bytes())
        .await
        .map_err(|e| FrameError::Io(e.to_string()))?;
    send.write_all(bytes)
        .await
        .map_err(|e| FrameError::Io(e.to_string()))?;
    Ok(())
}

/// The beginning of a request. Who sends it can announce anything, so the rest gets memory only once
/// it is known whose it is, and only as it comes.
pub struct Begun {
    length: usize,
    head: Vec<u8>,
}

impl Begun {
    pub async fn read(recv: &mut RecvStream) -> Result<Self, FrameError> {
        let length = read_length(recv, MAX_WIRE_REQUEST_BYTES).await?;
        let mut head = vec![0; length.min(Request::HEAD)];
        read_exact(recv, &mut head).await?;
        Ok(Self { length, head })
    }

    /// With the length itself.
    pub fn size(&self) -> u64 {
        (4 + self.length) as u64
    }

    pub fn tag(&self) -> Option<SpaceTag> {
        Request::tag_of(&self.head)
    }

    /// The answer if the device may not use the space, without reading the rest.
    pub fn unknown(&self) -> Option<Response> {
        Request::unknown(&self.head)
    }

    /// Read the rest, and check all of it.
    pub async fn finish(self, recv: &mut RecvStream) -> Result<Request, FrameError> {
        let mut bytes = self.head;
        while bytes.len() < self.length {
            let at = bytes.len();
            bytes.resize(self.length.min(at + 64 * 1024), 0);
            read_exact(recv, &mut bytes[at..]).await?;
        }
        Request::decode(&bytes).map_err(FrameError::Malformed)
    }
}

/// Write one canonical [`Request`] onto a bidirectional stream and finish the send side.
pub async fn write_request(send: &mut SendStream, req: &Request) -> Result<(), FrameError> {
    let encoded = req.encode();
    write_framed(send, &encoded).await?;
    send.finish().map_err(|e| FrameError::Io(e.to_string()))?;
    Ok(())
}

/// Write one canonical [`Response`] onto a bidirectional stream and finish the send side.
pub async fn write_response(send: &mut SendStream, resp: Response) -> Result<(), FrameError> {
    let encoded = resp.encode();
    // Writing can take long, and it is there twice until then.
    drop(resp);
    write_framed(send, &encoded).await?;
    send.finish().map_err(|e| FrameError::Io(e.to_string()))?;
    Ok(())
}

/// Write one `News` event frame onto a long-lived server unidirectional stream
/// (does NOT finish the stream).
pub async fn write_news_frame(send: &mut SendStream, resp: &Response) -> Result<(), FrameError> {
    let encoded = resp.encode();
    write_framed(send, &encoded).await
}

/// Read one strictly validated [`Response`] from a bidirectional or unidirectional stream.
pub async fn read_response(recv: &mut RecvStream) -> Result<Response, FrameError> {
    let mut buf = vec![0; read_length(recv, MAX_WIRE_RESPONSE_BYTES).await?];
    read_exact(recv, &mut buf).await?;
    Response::decode(&buf).map_err(FrameError::Malformed)
}
