//! Length-prefixed QUIC stream framing for `ALPN frt/box/1`.
//!
//! Checks outer length bounds (`MAX_WIRE_REQUEST_BYTES` / `MAX_WIRE_RESPONSE_BYTES`) BEFORE
//! allocating any payload buffer so a hostile peer cannot trigger an OOM allocation with a
//! bogus 4-byte length prefix.

use std::fmt;

use frt_box::message::{MAX_WIRE_REQUEST_BYTES, MAX_WIRE_RESPONSE_BYTES};
use frt_box::{Malformed, Request, Response};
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

async fn read_framed(recv: &mut RecvStream, max_bytes: usize) -> Result<Vec<u8>, FrameError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| FrameError::Io(e.to_string()))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 {
        return Err(FrameError::Empty);
    }
    if len > max_bytes {
        return Err(FrameError::TooLarge(len));
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| FrameError::Io(e.to_string()))?;
    Ok(buf)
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

/// Read one strictly validated [`Request`] from a client-opened bidirectional stream.
/// Returns `(request, wire_bytes)`.
pub async fn read_request(recv: &mut RecvStream) -> Result<(Request, u64), FrameError> {
    let buf = read_framed(recv, MAX_WIRE_REQUEST_BYTES).await?;
    let wire_bytes = (4 + buf.len()) as u64;
    let req = Request::decode(&buf).map_err(FrameError::Malformed)?;
    Ok((req, wire_bytes))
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
    let buf = read_framed(recv, MAX_WIRE_RESPONSE_BYTES).await?;
    Response::decode(&buf).map_err(FrameError::Malformed)
}
