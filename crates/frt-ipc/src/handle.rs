//! Typed OS handle wrappers and validation.
//!
//! App-side validation uses only `fstat` and `fcntl(F_GET_SEALS)`, both of which are in the
//! 54-call app sandbox allowlist. It never calls `getsockopt`.

use std::ffi::CStr;
use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

use crate::frame::MAX_HANDLES_PER_MESSAGE;

/// Maximum size of a single shared-memory region (64 MiB).
pub const MAX_REGION_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum size of a single sealed or writable buffer (64 MiB).
pub const MAX_BUFFER_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum size of a single staging area (64 MiB).
pub const MAX_STAGING_BYTES: u64 = 64 * 1024 * 1024;

/// `MFD_NOEXEC_SEAL` from `<linux/memfd.h>` (Linux 6.3+).
pub const MFD_NOEXEC_SEAL: libc::c_uint = 0x0008;
/// `F_SEAL_FUTURE_WRITE` from `<linux/fcntl.h>` (Linux 5.1+).
pub const F_SEAL_FUTURE_WRITE: libc::c_int = 0x0010;

/// Seals required on every read-only store-to-app region (`D4`).
pub const REGION_REQUIRED_SEALS: libc::c_int =
    libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | F_SEAL_FUTURE_WRITE | libc::F_SEAL_SEAL;

/// Minimum seals on a writable app-to-service buffer before it is sealed against writes.
pub const BUFFER_WRITABLE_SEALS: libc::c_int = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;

/// Seals required on a sealed app-to-service or forwarded app-to-app buffer.
pub const BUFFER_SEALED_SEALS: libc::c_int =
    libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;

/// Seals required on a writable staging area.
pub const STAGING_REQUIRED_SEALS: libc::c_int = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;

/// The declared handle kinds in the interface definition language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleKind {
    Region,
    Buffer,
    Staging,
    Channel,
    File,
}

impl HandleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::Buffer => "buffer",
            Self::Staging => "staging",
            Self::Channel => "channel",
            Self::File => "file",
        }
    }
}

/// Why a received OS handle did not match its expected kind or invariants.
#[derive(Debug)]
pub enum HandleError {
    WrongFileType,
    InvalidSize(u64),
    MissingSeals { required: i32, actual: i32 },
    Io(io::Error),
}

impl fmt::Display for HandleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongFileType => write!(f, "handle has wrong file type"),
            Self::InvalidSize(size) => write!(f, "handle has invalid size {size}"),
            Self::MissingSeals { required, actual } => {
                write!(
                    f,
                    "handle missing required seals: required {required:#x}, actual {actual:#x}"
                )
            }
            Self::Io(err) => write!(f, "handle validation I/O error: {err}"),
        }
    }
}

impl std::error::Error for HandleError {}

impl From<io::Error> for HandleError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// A stack-allocated set of up to [`MAX_HANDLES_PER_MESSAGE`] owned file descriptors.
///
/// Storing handles inline avoids heap allocations when receiving or decoding messages and ensures
/// every descriptor is closed automatically when dropped.
#[derive(Debug, Default)]
pub struct HandleSet {
    slots: [Option<OwnedFd>; MAX_HANDLES_PER_MESSAGE],
    len: usize,
}

impl HandleSet {
    pub const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_HANDLES_PER_MESSAGE],
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Push a handle. Returns `Err(fd)` if the set is already full.
    pub fn push(&mut self, fd: OwnedFd) -> Result<u8, OwnedFd> {
        if self.len >= MAX_HANDLES_PER_MESSAGE {
            return Err(fd);
        }
        let idx = self.len;
        self.slots[idx] = Some(fd);
        self.len += 1;
        Ok(idx as u8)
    }

    /// Take the handle at `index`, leaving `None` in its slot.
    pub fn take(&mut self, index: usize) -> Option<OwnedFd> {
        if index < self.len {
            self.slots[index].take()
        } else {
            None
        }
    }

    /// Collect raw file descriptors of all still-present handles into a stack buffer.
    pub fn as_raw_fds(&self) -> ([RawFd; MAX_HANDLES_PER_MESSAGE], usize) {
        let mut raw = [-1; MAX_HANDLES_PER_MESSAGE];
        let mut count = 0;
        for fd in self.slots[..self.len].iter().flatten() {
            raw[count] = fd.as_raw_fd();
            count += 1;
        }
        (raw, count)
    }
}

/// Common trait for typed IPC handles.
pub trait Handle: Sized + AsFd {
    const KIND: HandleKind;

    /// Validate a freshly received `OwnedFd` and wrap it.
    fn from_received(fd: OwnedFd) -> Result<Self, HandleError>;

    /// Unwrap the underlying `OwnedFd` (typically to attach it to an outgoing message).
    fn into_owned_fd(self) -> OwnedFd;
}

/// Query file metadata via `fstat` (allowed in the app sandbox).
pub fn stat_fd(fd: BorrowedFd<'_>) -> io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstat(fd.as_raw_fd(), &mut st) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(st)
    }
}

/// Read `memfd` seals via `fcntl(F_GET_SEALS)` (allowed in the app sandbox).
pub fn get_seals(fd: BorrowedFd<'_>) -> io::Result<libc::c_int> {
    let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
    if seals < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(seals)
    }
}

/// Apply `memfd` seals via `fcntl(F_ADD_SEALS)` (service side).
pub fn add_seals(fd: BorrowedFd<'_>, seals: libc::c_int) -> io::Result<()> {
    let rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, seals) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Create a `memfd` with `MFD_CLOEXEC | MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL` and size `size`.
///
/// Service side only (`memfd_create` is not in the app sandbox allowlist).
pub fn create_memfd(name: &CStr, size: u64) -> io::Result<OwnedFd> {
    let size_i64 = i64::try_from(size)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "memfd size overflow"))?;
    let raw = unsafe {
        libc::memfd_create(
            name.as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `memfd_create` returned a fresh, valid, owned file descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let rc = unsafe { libc::ftruncate(fd.as_raw_fd(), size_i64) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

fn check_reg_size(fd: BorrowedFd<'_>, max_size: u64) -> Result<u64, HandleError> {
    let st = stat_fd(fd)?;
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(HandleError::WrongFileType);
    }
    if st.st_size <= 0 {
        return Err(HandleError::InvalidSize(0));
    }
    let size = st.st_size as u64;
    if size > max_size {
        return Err(HandleError::InvalidSize(size));
    }
    Ok(size)
}

fn check_seals(fd: BorrowedFd<'_>, required: libc::c_int) -> Result<libc::c_int, HandleError> {
    let actual = get_seals(fd)?;
    if (actual & required) != required {
        return Err(HandleError::MissingSeals { required, actual });
    }
    Ok(actual)
}

/// Read-only shared-memory region (`handle<region>`), validated by its four seals (`D4`).
pub struct RegionFd {
    fd: OwnedFd,
    size: u64,
}

impl RegionFd {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            fd: self.fd.try_clone()?,
            size: self.size,
        })
    }
}

impl fmt::Debug for RegionFd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegionFd")
            .field("fd", &self.fd.as_raw_fd())
            .field("size", &self.size)
            .finish()
    }
}

impl AsFd for RegionFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Handle for RegionFd {
    const KIND: HandleKind = HandleKind::Region;

    fn from_received(fd: OwnedFd) -> Result<Self, HandleError> {
        let size = check_reg_size(fd.as_fd(), MAX_REGION_BYTES)?;
        check_seals(fd.as_fd(), REGION_REQUIRED_SEALS)?;
        Ok(Self { fd, size })
    }

    fn into_owned_fd(self) -> OwnedFd {
        self.fd
    }
}

/// App-to-service or forwarded app-to-app buffer (`handle<buffer>`).
///
/// Always carries at least `F_SEAL_SHRINK | F_SEAL_GROW`. Forwarded read-only buffers also carry
/// `F_SEAL_WRITE | F_SEAL_SEAL` (checked via [`BufferFd::is_sealed`]).
pub struct BufferFd {
    fd: OwnedFd,
    size: u64,
    seals: libc::c_int,
}

impl BufferFd {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn seals(&self) -> libc::c_int {
        self.seals
    }

    /// Returns `true` if the buffer is permanently sealed against all writes.
    pub fn is_sealed(&self) -> bool {
        (self.seals & BUFFER_SEALED_SEALS) == BUFFER_SEALED_SEALS
    }

    /// Re-verify that the buffer carries all four read-only seals (`F_SEAL_WRITE | SHRINK | GROW | SEAL`).
    pub fn verify_sealed(&mut self) -> Result<(), HandleError> {
        self.seals = check_seals(self.fd.as_fd(), BUFFER_SEALED_SEALS)?;
        Ok(())
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            fd: self.fd.try_clone()?,
            size: self.size,
            seals: self.seals,
        })
    }
}

impl fmt::Debug for BufferFd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BufferFd")
            .field("fd", &self.fd.as_raw_fd())
            .field("size", &self.size)
            .field("seals", &format_args!("{:#x}", self.seals))
            .finish()
    }
}

impl AsFd for BufferFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Handle for BufferFd {
    const KIND: HandleKind = HandleKind::Buffer;

    fn from_received(fd: OwnedFd) -> Result<Self, HandleError> {
        let size = check_reg_size(fd.as_fd(), MAX_BUFFER_BYTES)?;
        let seals = check_seals(fd.as_fd(), BUFFER_WRITABLE_SEALS)?;
        Ok(Self { fd, size, seals })
    }

    fn into_owned_fd(self) -> OwnedFd {
        self.fd
    }
}

/// Writable staging area (`handle<staging>`), sealed against resizing only.
pub struct StagingFd {
    fd: OwnedFd,
    size: u64,
}

impl StagingFd {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            fd: self.fd.try_clone()?,
            size: self.size,
        })
    }
}

impl fmt::Debug for StagingFd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StagingFd")
            .field("fd", &self.fd.as_raw_fd())
            .field("size", &self.size)
            .finish()
    }
}

impl AsFd for StagingFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Handle for StagingFd {
    const KIND: HandleKind = HandleKind::Staging;

    fn from_received(fd: OwnedFd) -> Result<Self, HandleError> {
        let size = check_reg_size(fd.as_fd(), MAX_STAGING_BYTES)?;
        check_seals(fd.as_fd(), STAGING_REQUIRED_SEALS)?;
        Ok(Self { fd, size })
    }

    fn into_owned_fd(self) -> OwnedFd {
        self.fd
    }
}

/// Connected IPC channel endpoint (`handle<channel>`).
///
/// Validated via `fstat` (`S_ISSOCK`) without calling `getsockopt`.
pub struct ChannelFd {
    fd: OwnedFd,
}

impl ChannelFd {
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            fd: self.fd.try_clone()?,
        })
    }
}

impl fmt::Debug for ChannelFd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelFd")
            .field("fd", &self.fd.as_raw_fd())
            .finish()
    }
}

impl AsFd for ChannelFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Handle for ChannelFd {
    const KIND: HandleKind = HandleKind::Channel;

    fn from_received(fd: OwnedFd) -> Result<Self, HandleError> {
        let st = stat_fd(fd.as_fd())?;
        if (st.st_mode & libc::S_IFMT) != libc::S_IFSOCK {
            return Err(HandleError::WrongFileType);
        }
        Ok(Self { fd })
    }

    fn into_owned_fd(self) -> OwnedFd {
        self.fd
    }
}

/// Regular file descriptor (`handle<file>`).
pub struct FileFd {
    fd: OwnedFd,
    size: u64,
}

impl FileFd {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            fd: self.fd.try_clone()?,
            size: self.size,
        })
    }
}

impl fmt::Debug for FileFd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileFd")
            .field("fd", &self.fd.as_raw_fd())
            .field("size", &self.size)
            .finish()
    }
}

impl AsFd for FileFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Handle for FileFd {
    const KIND: HandleKind = HandleKind::File;

    fn from_received(fd: OwnedFd) -> Result<Self, HandleError> {
        let st = stat_fd(fd.as_fd())?;
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(HandleError::WrongFileType);
        }
        if st.st_size < 0 {
            return Err(HandleError::InvalidSize(0));
        }
        Ok(Self {
            fd,
            size: st.st_size as u64,
        })
    }

    fn into_owned_fd(self) -> OwnedFd {
        self.fd
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::socket::ChannelPair;

    #[test]
    fn region_handle_requires_all_four_seals() {
        let fd = create_memfd(c"test-region", 4096).unwrap();
        // Without seals, RegionFd refuses it.
        let bad = RegionFd::from_received(fd.try_clone().unwrap());
        assert!(matches!(bad, Err(HandleError::MissingSeals { .. })));

        // Missing F_SEAL_FUTURE_WRITE is still refused.
        add_seals(fd.as_fd(), libc::F_SEAL_SHRINK | libc::F_SEAL_GROW).unwrap();
        let bad = RegionFd::from_received(fd.try_clone().unwrap());
        assert!(matches!(bad, Err(HandleError::MissingSeals { .. })));

        // With all four seals, accepted.
        add_seals(fd.as_fd(), F_SEAL_FUTURE_WRITE | libc::F_SEAL_SEAL).unwrap();
        let region = RegionFd::from_received(fd).unwrap();
        assert_eq!(region.size(), 4096);
    }

    #[test]
    fn buffer_and_staging_handle_validation() {
        let fd = create_memfd(c"test-buf", 8192).unwrap();
        assert!(BufferFd::from_received(fd.try_clone().unwrap()).is_err());
        assert!(StagingFd::from_received(fd.try_clone().unwrap()).is_err());

        add_seals(fd.as_fd(), BUFFER_WRITABLE_SEALS).unwrap();
        let mut buf = BufferFd::from_received(fd.try_clone().unwrap()).unwrap();
        assert_eq!(buf.size(), 8192);
        assert!(!buf.is_sealed());
        assert!(buf.verify_sealed().is_err());

        let staging = StagingFd::from_received(fd.try_clone().unwrap()).unwrap();
        assert_eq!(staging.size(), 8192);

        add_seals(fd.as_fd(), libc::F_SEAL_WRITE | libc::F_SEAL_SEAL).unwrap();
        buf.verify_sealed().unwrap();
        assert!(buf.is_sealed());
    }

    #[test]
    fn channel_handle_accepts_socket_and_rejects_memfd() {
        let (a, _b) = ChannelPair::service_to_app().unwrap();
        let ch = ChannelFd::from_received(a.into_owned_fd()).unwrap();
        assert!(ch.as_fd().as_raw_fd() >= 0);

        let mem = create_memfd(c"not-a-sock", 4096).unwrap();
        assert!(matches!(
            ChannelFd::from_received(mem),
            Err(HandleError::WrongFileType)
        ));
    }

    #[test]
    fn file_handle_accepts_regular_and_rejects_socket() {
        let mem = create_memfd(c"reg-file", 1024).unwrap();
        let file = FileFd::from_received(mem).unwrap();
        assert_eq!(file.size(), 1024);

        let (a, _b) = ChannelPair::service_to_app().unwrap();
        assert!(matches!(
            FileFd::from_received(a.into_owned_fd()),
            Err(HandleError::WrongFileType)
        ));
    }
}
