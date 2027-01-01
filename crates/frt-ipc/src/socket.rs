//! `SOCK_SEQPACKET` Unix socket transport with `sendto`, `sendmsg` and `recvmsg`.
//!
//! Key kernel properties verified in `plans/ipc_plan.md` section 2:
//! - App-side sending always uses `sendto` (never `sendmsg`), because `sendmsg`, `setsockopt`,
//!   and `getsockopt` are outside the 54-call app sandbox allowlist.
//! - `SO_PASSRIGHTS = 0` on the service end (and both ends of app-to-app pairs) blocks
//!   `SCM_RIGHTS` handle smuggling in the kernel (`EPERM`) even without seccomp.
//! - On `MSG_CTRUNC`, Linux still installs the handles that fit into `msg_control`, so every
//!   received FD is wrapped into `OwnedFd` before checking flags or headers.

use std::fmt;
use std::io;
use std::mem::size_of;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;

use crate::frame::{
    FrameHeader, HEADER_LEN, MAX_HANDLES_PER_MESSAGE, MAX_MESSAGE_BYTES, MAX_PAYLOAD_BYTES,
};
use crate::handle::{ChannelFd, Handle, HandleSet};
use crate::wire::Malformed;

/// `SO_PASSRIGHTS` from `<asm-generic/socket.h>` (Linux 6.16+).
const SO_PASSRIGHTS: libc::c_int = 83;
/// Requested `SO_SNDBUF` for app-to-app sockets (Linux doubles 128 KiB -> 256 KiB effective).
const APP_TO_APP_SNDBUF: libc::c_int = 128 * 1024;

/// Properly aligned control-message buffer for `SCM_RIGHTS`.
#[repr(C, align(16))]
struct CmsgBuf([u8; 256]);

impl CmsgBuf {
    const fn zeroed() -> Self {
        Self([0u8; 256])
    }
}

fn cmsg_space_for(handles: usize) -> usize {
    let bytes = handles * size_of::<libc::c_int>();
    unsafe { libc::CMSG_SPACE(bytes as libc::c_uint) as usize }
}

/// Error from sending a frame on a [`Socket`].
#[derive(Debug)]
pub enum SendError {
    /// Non-blocking socket buffer is full (`EAGAIN` / `EWOULDBLOCK`).
    WouldBlock,
    /// Peer closed the socket (`EPIPE` / `ECONNRESET`).
    Closed,
    /// Attempted to send handles on a socket that forbids them (`EPERM` / local policy).
    HandlesNotAllowed,
    /// Frame header or size is invalid.
    InvalidFrame(Malformed),
    /// Other OS error.
    Io(io::Error),
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WouldBlock => write!(f, "socket send would block"),
            Self::Closed => write!(f, "socket closed"),
            Self::HandlesNotAllowed => write!(f, "sending handles is not allowed on this socket"),
            Self::InvalidFrame(m) => write!(f, "invalid frame: {m}"),
            Self::Io(err) => write!(f, "socket send error: {err}"),
        }
    }
}

impl std::error::Error for SendError {}

/// Error from receiving a frame on a [`Socket`].
#[derive(Debug)]
pub enum RecvError {
    Malformed(Malformed),
    Io(io::Error),
}

impl fmt::Display for RecvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(m) => write!(f, "{m}"),
            Self::Io(err) => write!(f, "socket recv error: {err}"),
        }
    }
}

impl std::error::Error for RecvError {}

/// Borrowed view of a received frame stored in a caller-owned 64 KiB buffer.
#[derive(Debug)]
pub enum RecvBorrow<'a> {
    Frame {
        header: FrameHeader,
        payload: &'a [u8],
        handles: HandleSet,
    },
    WouldBlock,
    Closed,
}

/// Owned received frame.
#[derive(Debug)]
pub struct ReceivedFrame {
    pub header: FrameHeader,
    pub payload: Vec<u8>,
    pub handles: HandleSet,
}

/// Owned outcome of [`Socket::recv_frame`].
#[derive(Debug)]
pub enum RecvOutcome {
    Frame(ReceivedFrame),
    WouldBlock,
    Closed,
}

/// One endpoint of a `SOCK_SEQPACKET` Unix socket channel.
pub struct Socket {
    fd: OwnedFd,
    allow_send_handles: bool,
}

impl fmt::Debug for Socket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Socket")
            .field("fd", &self.fd.as_raw_fd())
            .field("allow_send_handles", &self.allow_send_handles)
            .finish()
    }
}

impl AsFd for Socket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl AsRawFd for Socket {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

/// Factory for connected `SOCK_SEQPACKET` channel pairs with kernel options configured up front.
pub struct ChannelPair;

impl ChannelPair {
    /// Service-to-app pair: `(service, app)`.
    ///
    /// Sets `SO_PASSRIGHTS = 0` on the service socket so the app cannot send handles even without
    /// a sandbox, while the service can still send handles to the app.
    pub fn service_to_app() -> io::Result<(Socket, Socket)> {
        let (service_fd, app_fd) = create_seqpacket_pair()?;
        set_passrights(service_fd.as_fd(), false)?;
        Ok((
            Socket {
                fd: service_fd,
                allow_send_handles: true,
            },
            Socket {
                fd: app_fd,
                allow_send_handles: false,
            },
        ))
    }

    /// App-to-app pair: `(left, right)`.
    ///
    /// Sets `SO_PASSRIGHTS = 0` and `SO_SNDBUF = 128 KiB` (256 KiB effective kernel buffer) on
    /// both ends.
    pub fn app_to_app() -> io::Result<(Socket, Socket)> {
        let (left_fd, right_fd) = create_seqpacket_pair()?;
        for fd in [&left_fd, &right_fd] {
            set_passrights(fd.as_fd(), false)?;
            set_sndbuf(fd.as_fd(), APP_TO_APP_SNDBUF)?;
        }
        Ok((
            Socket {
                fd: left_fd,
                allow_send_handles: false,
            },
            Socket {
                fd: right_fd,
                allow_send_handles: false,
            },
        ))
    }

    /// Service-to-service pair: both ends may send handles.
    pub fn service_to_service() -> io::Result<(Socket, Socket)> {
        let (left_fd, right_fd) = create_seqpacket_pair()?;
        Ok((
            Socket {
                fd: left_fd,
                allow_send_handles: true,
            },
            Socket {
                fd: right_fd,
                allow_send_handles: true,
            },
        ))
    }
}

fn create_seqpacket_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1 as libc::c_int; 2];
    let rc = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
            fds.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `socketpair` returned two newly created valid descriptors.
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

fn set_passrights(fd: BorrowedFd<'_>, allow: bool) -> io::Result<()> {
    let val: libc::c_int = i32::from(allow);
    let rc = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            SO_PASSRIGHTS,
            ptr::from_ref(&val).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn set_sndbuf(fd: BorrowedFd<'_>, size: libc::c_int) -> io::Result<()> {
    let rc = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            ptr::from_ref(&size).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn set_nonblocking(fd: BorrowedFd<'_>) -> io::Result<()> {
    // Uses only `fcntl`, which is in the 54-call app sandbox allowlist.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if (flags & libc::O_NONBLOCK) == 0 {
        let rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

impl Socket {
    /// Wrap a validated `ChannelFd` received over IPC or inherited from the broker.
    ///
    /// Uses only `fcntl` (`O_NONBLOCK`); never calls `setsockopt` or `getsockopt`.
    pub fn from_channel_fd(channel: ChannelFd, allow_send_handles: bool) -> io::Result<Self> {
        let fd = channel.into_owned_fd();
        set_nonblocking(fd.as_fd())?;
        Ok(Self {
            fd,
            allow_send_handles,
        })
    }

    /// Wrap a raw inherited `OwnedFd` (caller is responsible for it being a `SOCK_SEQPACKET`).
    pub fn from_owned_fd(fd: OwnedFd, allow_send_handles: bool) -> io::Result<Self> {
        set_nonblocking(fd.as_fd())?;
        Ok(Self {
            fd,
            allow_send_handles,
        })
    }

    pub fn into_owned_fd(self) -> OwnedFd {
        self.fd
    }

    pub fn allow_send_handles(&self) -> bool {
        self.allow_send_handles
    }

    /// Send a validated frame header, payload, and optional handles.
    ///
    /// Uses `sendto` whenever `handles` is empty (required for sandboxed apps) and `sendmsg`
    /// only when handles are attached.
    pub fn send_frame(
        &self,
        header: FrameHeader,
        payload: &[u8],
        handles: &[RawFd],
    ) -> Result<(), SendError> {
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(SendError::InvalidFrame(Malformed::TooLarge));
        }
        if handles.len() > MAX_HANDLES_PER_MESSAGE {
            return Err(SendError::InvalidFrame(Malformed::TooManyHandles(
                handles.len().min(u8::MAX as usize) as u8,
            )));
        }
        if usize::from(header.handles) != handles.len() {
            return Err(SendError::InvalidFrame(Malformed::HandleCountMismatch {
                header: header.handles,
                received: handles.len(),
            }));
        }
        let header_bytes = header.encode().map_err(SendError::InvalidFrame)?;
        if !handles.is_empty() && !self.allow_send_handles {
            return Err(SendError::HandlesNotAllowed);
        }

        let total = HEADER_LEN + payload.len();
        if total <= 1024 {
            let mut packet = [0u8; 1024];
            packet[..HEADER_LEN].copy_from_slice(&header_bytes);
            packet[HEADER_LEN..total].copy_from_slice(payload);
            self.send_raw(&packet[..total], handles)
        } else {
            let mut packet = Vec::with_capacity(total);
            packet.extend_from_slice(&header_bytes);
            packet.extend_from_slice(payload);
            self.send_raw(&packet, handles)
        }
    }

    /// Send a pre-encoded packet (`header + payload`) with optional `SCM_RIGHTS` handles.
    ///
    /// Uses `sendto` whenever `handles.is_empty()`. Refuses empty (0-byte) or >64 KiB packets.
    pub fn send_raw(&self, packet: &[u8], handles: &[RawFd]) -> Result<(), SendError> {
        if packet.is_empty() {
            return Err(SendError::InvalidFrame(Malformed::Truncated));
        }
        if packet.len() > MAX_MESSAGE_BYTES {
            return Err(SendError::InvalidFrame(Malformed::TooLarge));
        }
        if handles.len() > MAX_HANDLES_PER_MESSAGE {
            return Err(SendError::InvalidFrame(Malformed::TooManyHandles(
                handles.len().min(u8::MAX as usize) as u8,
            )));
        }
        if handles.is_empty() {
            self.send_plain(packet)
        } else {
            self.send_with_handles(packet, handles)
        }
    }

    fn send_plain(&self, packet: &[u8]) -> Result<(), SendError> {
        loop {
            let n = unsafe {
                libc::sendto(
                    self.fd.as_raw_fd(),
                    packet.as_ptr().cast(),
                    packet.len(),
                    libc::MSG_NOSIGNAL,
                    ptr::null(),
                    0,
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(libc::EAGAIN) => return Err(SendError::WouldBlock),
                    Some(libc::EPIPE | libc::ECONNRESET) => return Err(SendError::Closed),
                    _ => return Err(SendError::Io(err)),
                }
            }
            if n as usize != packet.len() {
                return Err(SendError::Io(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "short SEQPACKET send",
                )));
            }
            return Ok(());
        }
    }

    fn send_with_handles(&self, packet: &[u8], handles: &[RawFd]) -> Result<(), SendError> {
        let mut iov = libc::iovec {
            iov_base: packet.as_ptr() as *mut libc::c_void,
            iov_len: packet.len(),
        };
        let mut cmsg_buf = CmsgBuf::zeroed();
        let data_len = std::mem::size_of_val(handles);
        let space = cmsg_space_for(handles.len());
        assert!(space <= cmsg_buf.0.len());

        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsg_buf.0.as_mut_ptr().cast();
        msg.msg_controllen = space as _;

        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            assert!(!cmsg.is_null());
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(data_len as libc::c_uint) as _;
            let dst = libc::CMSG_DATA(cmsg).cast::<libc::c_int>();
            for (i, &fd) in handles.iter().enumerate() {
                ptr::write_unaligned(dst.add(i), fd);
            }
        }

        loop {
            let n = unsafe { libc::sendmsg(self.fd.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) };
            if n < 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(libc::EAGAIN) => return Err(SendError::WouldBlock),
                    Some(libc::EPIPE | libc::ECONNRESET) => return Err(SendError::Closed),
                    Some(libc::EPERM) => return Err(SendError::HandlesNotAllowed),
                    _ => return Err(SendError::Io(err)),
                }
            }
            if n as usize != packet.len() {
                return Err(SendError::Io(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "short SEQPACKET sendmsg",
                )));
            }
            return Ok(());
        }
    }

    /// Receive a frame into a caller-owned 64 KiB buffer without extra copies.
    pub fn recv_into<'a>(
        &self,
        buf: &'a mut [u8; MAX_MESSAGE_BYTES],
    ) -> Result<RecvBorrow<'a>, RecvError> {
        self.recv_into_with_max_handles(buf, MAX_HANDLES_PER_MESSAGE)
    }

    /// Receive a frame into an owned [`ReceivedFrame`].
    pub fn recv_frame(&self) -> Result<RecvOutcome, RecvError> {
        let mut buf = [0u8; MAX_MESSAGE_BYTES];
        match self.recv_into(&mut buf)? {
            RecvBorrow::Frame {
                header,
                payload,
                handles,
            } => Ok(RecvOutcome::Frame(ReceivedFrame {
                header,
                payload: payload.to_vec(),
                handles,
            })),
            RecvBorrow::WouldBlock => Ok(RecvOutcome::WouldBlock),
            RecvBorrow::Closed => Ok(RecvOutcome::Closed),
        }
    }

    /// Internal receive allowing tests to verify `MSG_CTRUNC` cleanup with a smaller cmsg cap.
    pub(crate) fn recv_into_with_max_handles<'a>(
        &self,
        buf: &'a mut [u8; MAX_MESSAGE_BYTES],
        max_handles: usize,
    ) -> Result<RecvBorrow<'a>, RecvError> {
        let cap = max_handles.min(MAX_HANDLES_PER_MESSAGE);
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        let mut cmsg_buf = CmsgBuf::zeroed();
        let space = cmsg_space_for(cap);
        assert!(space <= cmsg_buf.0.len());

        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsg_buf.0.as_mut_ptr().cast();
        msg.msg_controllen = space as _;

        let mut was_reset = false;
        let n = loop {
            let rc =
                unsafe { libc::recvmsg(self.fd.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(libc::EAGAIN) => return Ok(RecvBorrow::WouldBlock),
                    // The other side has closed without reading everything. Linux says so once,
                    // before the messages that it had sent.
                    Some(libc::ECONNRESET) if !was_reset => {
                        was_reset = true;
                        continue;
                    }
                    Some(libc::ECONNRESET) => return Ok(RecvBorrow::Closed),
                    _ => return Err(RecvError::Io(err)),
                }
            }
            break rc as usize;
        };

        // CRITICAL: extract and wrap EVERY received FD into `OwnedFd` BEFORE inspecting
        // `n == 0`, `MSG_TRUNC`, `MSG_CTRUNC`, or the frame header. Any early return then
        // automatically drops `handles` and closes all descriptors.
        let mut handles = HandleSet::new();
        let mut overflow_handles = false;
        unsafe {
            let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
            let hdr_len = libc::CMSG_LEN(0) as usize;
            while !cmsg.is_null() {
                if (*cmsg).cmsg_level == libc::SOL_SOCKET
                    && (*cmsg).cmsg_type == libc::SCM_RIGHTS
                    && ((*cmsg).cmsg_len as usize) >= hdr_len
                {
                    let data_len = (*cmsg).cmsg_len as usize - hdr_len;
                    let count = data_len / size_of::<libc::c_int>();
                    let data = libc::CMSG_DATA(cmsg).cast::<libc::c_int>();
                    for i in 0..count {
                        let raw_fd = ptr::read_unaligned(data.add(i));
                        // SAFETY: kernel installed `raw_fd` into our FD table via `SCM_RIGHTS`.
                        let owned = OwnedFd::from_raw_fd(raw_fd);
                        if handles.push(owned).is_err() {
                            // `owned` is dropped right here, closing the descriptor.
                            overflow_handles = true;
                        }
                    }
                }
                cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
            }
        }

        if n == 0 {
            return Ok(RecvBorrow::Closed);
        }
        if (msg.msg_flags & libc::MSG_TRUNC) != 0 {
            return Err(RecvError::Malformed(Malformed::MessageTruncated));
        }
        if (msg.msg_flags & libc::MSG_CTRUNC) != 0 || overflow_handles {
            return Err(RecvError::Malformed(Malformed::HandlesTruncated));
        }
        if n < HEADER_LEN {
            return Err(RecvError::Malformed(Malformed::Truncated));
        }

        let mut raw_header = [0u8; HEADER_LEN];
        raw_header.copy_from_slice(&buf[..HEADER_LEN]);
        let header = FrameHeader::decode(raw_header).map_err(RecvError::Malformed)?;
        if usize::from(header.handles) != handles.len() {
            return Err(RecvError::Malformed(Malformed::HandleCountMismatch {
                header: header.handles,
                received: handles.len(),
            }));
        }

        Ok(RecvBorrow::Frame {
            header,
            payload: &buf[HEADER_LEN..n],
            handles,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handle::{REGION_REQUIRED_SEALS, RegionFd, add_seals, create_memfd};

    fn open_fd_count() -> usize {
        std::fs::read_dir("/proc/self/fd").unwrap().count()
    }

    #[test]
    fn passrights_blocks_app_to_service_and_allows_service_to_app() {
        let (service, app) = ChannelPair::service_to_app().unwrap();

        // Service -> app with handle succeeds.
        let mem = create_memfd(c"s2a", 4096).unwrap();
        add_seals(mem.as_fd(), REGION_REQUIRED_SEALS).unwrap();
        let hdr = FrameHeader::event(1, 1);
        service.send_frame(hdr, &[0], &[mem.as_raw_fd()]).unwrap();
        drop(mem);

        let RecvOutcome::Frame(frame) = app.recv_frame().unwrap() else {
            panic!("expected frame");
        };
        assert_eq!(frame.header, hdr);
        assert_eq!(frame.payload, [0]);
        let mut hs = frame.handles;
        assert_eq!(hs.len(), 1);
        let region = RegionFd::from_received(hs.take(0).unwrap()).unwrap();
        assert_eq!(region.size(), 4096);

        // App -> service with handle is blocked in the kernel by SO_PASSRIGHTS = 0 (EPERM).
        let mem2 = create_memfd(c"a2s", 4096).unwrap();
        let raw_hdr = FrameHeader::call(1, 1, 1, 0).encode().unwrap();
        let mut pkt = [0u8; HEADER_LEN + 1];
        pkt[..HEADER_LEN].copy_from_slice(&raw_hdr);
        let err = app.send_raw(&pkt, &[mem2.as_raw_fd()]).unwrap_err();
        assert!(matches!(err, SendError::HandlesNotAllowed), "{err:?}");

        // Plain app -> service sendto still works.
        app.send_frame(FrameHeader::call(1, 1, 0, 0), b"ok", &[])
            .unwrap();
        let RecvOutcome::Frame(frame) = service.recv_frame().unwrap() else {
            panic!("expected frame");
        };
        assert_eq!(frame.payload, b"ok");
    }

    #[test]
    fn ctrunc_trunc_zero_byte_and_bad_headers_leak_zero_fds() {
        let (service, app) = ChannelPair::service_to_app().unwrap();
        let mut fds = Vec::new();
        for _ in 0..20 {
            fds.push(create_memfd(c"leak-check", 4096).unwrap());
        }
        let raw_4: Vec<RawFd> = fds[..4].iter().map(AsRawFd::as_raw_fd).collect();
        let raw_20: Vec<RawFd> = fds.iter().map(AsRawFd::as_raw_fd).collect();

        // Helper to send arbitrary packet + arbitrary handle list via raw sendmsg (bypassing
        // Socket::send_raw's 16-handle and 64 KiB guards to simulate a hostile peer).
        let raw_send = |packet: &[u8], raw_fds: &[RawFd]| {
            let mut iov = libc::iovec {
                iov_base: packet.as_ptr() as *mut libc::c_void,
                iov_len: packet.len(),
            };
            let mut cmsg_buf = CmsgBuf::zeroed();
            let data_len = std::mem::size_of_val(raw_fds);
            let space = cmsg_space_for(raw_fds.len());
            let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            if !raw_fds.is_empty() {
                msg.msg_control = cmsg_buf.0.as_mut_ptr().cast();
                msg.msg_controllen = space as _;
                unsafe {
                    let cmsg = libc::CMSG_FIRSTHDR(&msg);
                    (*cmsg).cmsg_level = libc::SOL_SOCKET;
                    (*cmsg).cmsg_type = libc::SCM_RIGHTS;
                    (*cmsg).cmsg_len = libc::CMSG_LEN(data_len as libc::c_uint) as _;
                    let dst = libc::CMSG_DATA(cmsg).cast::<libc::c_int>();
                    for (i, &fd) in raw_fds.iter().enumerate() {
                        ptr::write_unaligned(dst.add(i), fd);
                    }
                }
            }
            let sent = unsafe { libc::sendmsg(service.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) };
            assert_eq!(sent as usize, packet.len());
        };

        let before = open_fd_count();

        // Repeat 50 times across all error cases (~2,000+ handles transferred) so any leak is
        // unmistakable even when other unit tests run concurrently in the same process.
        for _ in 0..50 {
            // 1. MSG_CTRUNC (small cmsg cap): 4 handles into a 1-handle cmsg buffer.
            let pkt4 = FrameHeader::event(1, 4).encode().unwrap();
            service.send_raw(&pkt4, &raw_4).unwrap();
            let mut buf = [0u8; MAX_MESSAGE_BYTES];
            let err = app.recv_into_with_max_handles(&mut buf, 1).unwrap_err();
            assert!(
                matches!(err, RecvError::Malformed(Malformed::HandlesTruncated)),
                "{err:?}"
            );

            // 2. MSG_CTRUNC (real 16-handle cap): 20 handles into standard recv_frame.
            let pkt16 = FrameHeader::event(1, 16).encode().unwrap();
            raw_send(&pkt16, &raw_20);
            let err = app.recv_frame().unwrap_err();
            assert!(
                matches!(err, RecvError::Malformed(Malformed::HandlesTruncated)),
                "{err:?}"
            );

            // 3. Bad header with attached handles must close all handles.
            let mut bad_pkt = pkt4;
            bad_pkt[10] = 0xff; // non-zero reserved
            service.send_raw(&bad_pkt, &raw_4).unwrap();
            let err = app.recv_frame().unwrap_err();
            assert!(
                matches!(err, RecvError::Malformed(Malformed::NonZeroReserved(_))),
                "{err:?}"
            );

            // 4. Handle count mismatch in header must close all handles.
            let mismatch = FrameHeader::event(1, 2).encode().unwrap();
            service.send_raw(&mismatch, &raw_4).unwrap();
            let err = app.recv_frame().unwrap_err();
            assert!(
                matches!(
                    err,
                    RecvError::Malformed(Malformed::HandleCountMismatch {
                        header: 2,
                        received: 4
                    })
                ),
                "{err:?}"
            );

            // 5. 0-byte raw send on SOCK_SEQPACKET makes recv return Closed (and closes handles).
            raw_send(&[], &raw_4);
            assert!(matches!(app.recv_frame().unwrap(), RecvOutcome::Closed));

            // 6. MSG_TRUNC: send > 64 KiB raw packet with attached handles.
            let big = vec![0xaa; MAX_MESSAGE_BYTES + 16];
            raw_send(&big, &raw_4);
            let err = app.recv_frame().unwrap_err();
            assert!(
                matches!(err, RecvError::Malformed(Malformed::MessageTruncated)),
                "{err:?}"
            );
        }

        let after = open_fd_count();
        // The loop exercises >1,600 handles across MSG_CTRUNC/bad-header/0-byte/MSG_TRUNC paths
        // (850+ from MSG_CTRUNC alone), so any leak dwarfs concurrent parallel unit-test FD churn.
        // Exact `before == after` (0 margin) is verified in the dedicated `tests/leaks.rs` binary.
        assert!(
            after <= before + 128,
            "FD leak detected: before={before}, after={after}"
        );
    }

    #[test]
    fn app_to_app_socket_buffer_is_256_kib_and_blocks_handles() {
        let (a, b) = ChannelPair::app_to_app().unwrap();
        let payload = vec![0x55; MAX_PAYLOAD_BYTES];
        let mut sent = 0;
        for call in 1..=10 {
            match a.send_frame(FrameHeader::call(1, call, 0, 0), &payload, &[]) {
                Ok(()) => sent += 1,
                Err(SendError::WouldBlock) => break,
                Err(other) => panic!("unexpected send error: {other}"),
            }
        }
        // Linux doubles SO_SNDBUF=128 KiB to 256 KiB, holding 4 messages of 64 KiB before EAGAIN.
        assert!(
            (3..=5).contains(&sent),
            "expected ~4 64 KiB messages in 256 KiB buffer, got {sent}"
        );

        // Handles are blocked in both directions.
        let mem = create_memfd(c"a2a", 4096).unwrap();
        let hdr = FrameHeader::call(1, 99, 1, 0).encode().unwrap();
        assert!(matches!(
            b.send_raw(&hdr, &[mem.as_raw_fd()]),
            Err(SendError::HandlesNotAllowed)
        ));
    }
}
