//! Landlock ABI 8 filesystem, network, and scope ruleset builder (raw Linux syscalls, no extra
//! crates).
//!
//! Requires Landlock ABI >= 6 so `LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET` and
//! `LANDLOCK_SCOPE_SIGNAL` are enforced alongside filesystem and TCP restrictions.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::profiles::Profile;

/// Minimum Landlock ABI version required by FRT (ABI 6 introduces `SCOPE` restrictions).
pub const MIN_LANDLOCK_ABI: u32 = 6;

const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1 << 0;
const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;

// Filesystem access rights (`<linux/landlock.h>`).
pub const FS_EXECUTE: u64 = 1 << 0;
pub const FS_WRITE_FILE: u64 = 1 << 1;
pub const FS_READ_FILE: u64 = 1 << 2;
pub const FS_READ_DIR: u64 = 1 << 3;
pub const FS_REMOVE_DIR: u64 = 1 << 4;
pub const FS_REMOVE_FILE: u64 = 1 << 5;
pub const FS_MAKE_CHAR: u64 = 1 << 6;
pub const FS_MAKE_DIR: u64 = 1 << 7;
pub const FS_MAKE_REG: u64 = 1 << 8;
pub const FS_MAKE_SOCK: u64 = 1 << 9;
pub const FS_MAKE_FIFO: u64 = 1 << 10;
pub const FS_MAKE_BLOCK: u64 = 1 << 11;
pub const FS_MAKE_SYM: u64 = 1 << 12;
pub const FS_REFER: u64 = 1 << 13;
pub const FS_TRUNCATE: u64 = 1 << 14;
pub const FS_IOCTL_DEV: u64 = 1 << 15;

// Network access rights (ABI >= 4).
pub const NET_BIND_TCP: u64 = 1 << 0;
pub const NET_CONNECT_TCP: u64 = 1 << 1;

// Scope flags (ABI >= 6).
pub const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
pub const SCOPE_SIGNAL: u64 = 1 << 1;

/// All filesystem rights defined up to Landlock ABI 1.
const FS_ALL_ABI1: u64 = FS_EXECUTE
    | FS_WRITE_FILE
    | FS_READ_FILE
    | FS_READ_DIR
    | FS_REMOVE_DIR
    | FS_REMOVE_FILE
    | FS_MAKE_CHAR
    | FS_MAKE_DIR
    | FS_MAKE_REG
    | FS_MAKE_SOCK
    | FS_MAKE_FIFO
    | FS_MAKE_BLOCK
    | FS_MAKE_SYM;

/// Read + list + execute rights for shared library directories (`/usr/lib`, `/usr/lib64`).
pub const LIB_DIR_RIGHTS: u64 = FS_READ_FILE | FS_READ_DIR | FS_EXECUTE;
/// Read-only rights for package directories (`/app`).
pub const PACKAGE_DIR_RIGHTS: u64 = FS_READ_FILE | FS_READ_DIR;
/// Rights for the single target executable (`/app/bin/app` or `/store/bin/store`).
pub const TARGET_EXE_RIGHTS: u64 = FS_READ_FILE | FS_EXECUTE;
/// Read-write database directory rights for `Profile::Store` (`/db`).
///
/// Explicitly omits `FS_EXECUTE`, `FS_IOCTL_DEV`, and special-node creation (`MAKE_CHAR`,
/// `MAKE_BLOCK`, `MAKE_SOCK`, `MAKE_FIFO`, `MAKE_SYM`).
pub const STORE_DB_DIR_RIGHTS: u64 = FS_READ_FILE
    | FS_WRITE_FILE
    | FS_READ_DIR
    | FS_REMOVE_DIR
    | FS_REMOVE_FILE
    | FS_MAKE_DIR
    | FS_MAKE_REG
    | FS_REFER
    | FS_TRUNCATE;

#[repr(C)]
struct LandlockRulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// Must be packed (`sizeof == 12`) to match `struct landlock_path_beneath_attr` in Linux uapi.
#[repr(C, packed)]
struct LandlockPathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// Configuration describing the filesystem paths allowed inside a Landlock domain.
#[derive(Debug, Clone)]
pub struct LandlockConfig {
    pub profile: Profile,
    /// Target executable allowed `READ_FILE | EXECUTE` (e.g. `/app/bin/app`).
    /// Ignored for [`Profile::Server`], which locks itself after startup and allows no program
    /// execution anywhere.
    pub target_exe: PathBuf,
    /// Read-only directories allowed `READ_FILE | READ_DIR` (e.g. `/app`).
    pub read_only_dirs: Vec<PathBuf>,
    /// Read-write directories allowed [`STORE_DB_DIR_RIGHTS`] (used for [`Profile::Store`] and
    /// [`Profile::Server`]).
    pub read_write_dirs: Vec<PathBuf>,
    /// Whether to include the standard system dynamic-loader paths (`/usr/lib`, `/usr/lib64`,
    /// `/etc/ld.so.cache`, `/dev/null`).
    pub include_system_paths: bool,
}

impl LandlockConfig {
    /// Standard configuration for an app mounted inside `bwrap` at `/app`.
    #[must_use]
    pub fn for_bwrap_app(profile: Profile, target_exe: impl Into<PathBuf>) -> Self {
        Self {
            profile,
            target_exe: target_exe.into(),
            read_only_dirs: vec![PathBuf::from("/app")],
            read_write_dirs: Vec::new(),
            include_system_paths: true,
        }
    }

    /// Standard configuration for a store mounted inside `bwrap` with `/db`.
    #[must_use]
    pub fn for_bwrap_store(target_exe: impl Into<PathBuf>, db_dir: impl Into<PathBuf>) -> Self {
        Self {
            profile: Profile::Store,
            target_exe: target_exe.into(),
            read_only_dirs: Vec::new(),
            read_write_dirs: vec![db_dir.into()],
            include_system_paths: true,
        }
    }

    /// Standard self-locking configuration for `frt-server` restricted to its single data folder
    /// (plus `/dev/null`), with zero `FS_EXECUTE` rights and UDP/TCP networking permitted.
    #[must_use]
    pub fn for_server(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            profile: Profile::Server,
            target_exe: PathBuf::new(),
            read_only_dirs: Vec::new(),
            read_write_dirs: vec![data_dir.into()],
            include_system_paths: false,
        }
    }
}

/// Where the fonts of the system are.
pub const FONTS_DIR: &str = "/usr/share/fonts";

impl LandlockConfig {
    /// For the UI service, which locks itself: libraries and fonts, read-only, and nothing to run.
    #[must_use]
    pub fn for_ui() -> Self {
        Self {
            profile: Profile::Ui,
            target_exe: PathBuf::new(),
            read_only_dirs: [FONTS_DIR, "/usr/lib", "/usr/lib64"]
                .map(PathBuf::from)
                .into_iter()
                .filter(|dir| dir.is_dir())
                .collect(),
            read_write_dirs: Vec::new(),
            include_system_paths: false,
        }
    }
}

/// Query the running kernel's Landlock ABI version.
pub fn query_abi() -> io::Result<u32> {
    let rc = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<LandlockRulesetAttr>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc as u32)
    }
}

/// Mask of handled filesystem access flags supported by `abi`.
#[must_use]
pub const fn handled_fs_for_abi(abi: u32) -> u64 {
    let mut fs = FS_ALL_ABI1;
    if abi >= 2 {
        fs |= FS_REFER;
    }
    if abi >= 3 {
        fs |= FS_TRUNCATE;
    }
    if abi >= 5 {
        fs |= FS_IOCTL_DEV;
    }
    fs
}

/// Mask of handled TCP network access flags supported by `abi`.
#[must_use]
pub const fn handled_net_for_abi(abi: u32) -> u64 {
    if abi >= 4 {
        NET_BIND_TCP | NET_CONNECT_TCP
    } else {
        0
    }
}

/// Mask of Landlock scopes supported by `abi`.
#[must_use]
pub const fn scoped_for_abi(abi: u32) -> u64 {
    if abi >= 6 {
        SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL
    } else {
        0
    }
}

fn open_path_fd(path: &Path) -> io::Result<OwnedFd> {
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains interior NUL"))?;
    let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

fn add_path_rule(ruleset_fd: i32, path: &Path, allowed_access: u64) -> io::Result<()> {
    let path_fd = open_path_fd(path)?;
    let attr = LandlockPathBeneathAttr {
        allowed_access,
        parent_fd: path_fd.as_raw_fd(),
    };
    let rc = unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset_fd,
            LANDLOCK_RULE_PATH_BENEATH,
            &attr as *const LandlockPathBeneathAttr,
            0u32,
        )
    };
    if rc < 0 {
        Err(io::Error::new(
            io::Error::last_os_error().kind(),
            format!(
                "landlock_add_rule({}, 0x{:x}) failed: {}",
                path.display(),
                allowed_access,
                io::Error::last_os_error()
            ),
        ))
    } else {
        Ok(())
    }
}

/// Create, populate, and enforce the Landlock ruleset on the calling thread.
///
/// Caller must ensure `PR_SET_NO_NEW_PRIVS` is already set (this function calls
/// [`crate::set_no_new_privs`] defensively). Returns the kernel's Landlock ABI version.
pub fn apply(cfg: &LandlockConfig) -> io::Result<u32> {
    let abi = query_abi()?;
    if abi < MIN_LANDLOCK_ABI {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "Landlock ABI {abi} is older than the required ABI {MIN_LANDLOCK_ABI} (scopes)"
            ),
        ));
    }

    if !cfg.read_write_dirs.is_empty() && !matches!(cfg.profile, Profile::Store | Profile::Server) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "read-write Landlock directories are only permitted for Profile::Store and Profile::Server",
        ));
    }

    let handled_fs = handled_fs_for_abi(abi);
    // Profile::Server allows UDP and TCP networking (`O1 Phase B.6`).
    let handled_net = if cfg.profile == Profile::Server {
        0
    } else {
        handled_net_for_abi(abi)
    };
    let scoped = scoped_for_abi(abi);

    let attr = LandlockRulesetAttr {
        handled_access_fs: handled_fs,
        handled_access_net: handled_net,
        scoped,
    };
    let ruleset_fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &attr as *const LandlockRulesetAttr,
            std::mem::size_of::<LandlockRulesetAttr>(),
            0u32,
        )
    };
    if ruleset_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let ruleset_fd = unsafe { OwnedFd::from_raw_fd(ruleset_fd as i32) };
    let rfd = ruleset_fd.as_raw_fd();

    if cfg.include_system_paths {
        add_path_rule(rfd, Path::new("/usr/lib"), LIB_DIR_RIGHTS & handled_fs)?;
        if Path::new("/usr/lib64").exists() {
            add_path_rule(rfd, Path::new("/usr/lib64"), LIB_DIR_RIGHTS & handled_fs)?;
        }
        if Path::new("/etc/ld.so.cache").exists() {
            add_path_rule(
                rfd,
                Path::new("/etc/ld.so.cache"),
                FS_READ_FILE & handled_fs,
            )?;
        }
        if Path::new("/dev/null").exists() {
            add_path_rule(
                rfd,
                Path::new("/dev/null"),
                (FS_READ_FILE | FS_WRITE_FILE) & handled_fs,
            )?;
        }
    } else if cfg.profile == Profile::Server && Path::new("/dev/null").exists() {
        add_path_rule(
            rfd,
            Path::new("/dev/null"),
            (FS_READ_FILE | FS_WRITE_FILE) & handled_fs,
        )?;
    }

    for dir in &cfg.read_only_dirs {
        add_path_rule(rfd, dir, PACKAGE_DIR_RIGHTS & handled_fs)?;
    }
    for dir in &cfg.read_write_dirs {
        add_path_rule(rfd, dir, STORE_DB_DIR_RIGHTS & handled_fs)?;
    }

    // Target executable itself: READ_FILE | EXECUTE only (no directory flags).
    // These lock themselves after their start, and run no other program.
    if !matches!(cfg.profile, Profile::Server | Profile::Ui) {
        add_path_rule(rfd, &cfg.target_exe, TARGET_EXE_RIGHTS & handled_fs)?;
    }

    crate::set_no_new_privs()?;

    let rc = unsafe { libc::syscall(libc::SYS_landlock_restrict_self, rfd, 0u32) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(abi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uapi_struct_sizes_match_linux_headers() {
        assert_eq!(std::mem::size_of::<LandlockRulesetAttr>(), 24);
        assert_eq!(std::mem::size_of::<LandlockPathBeneathAttr>(), 12);
    }

    #[test]
    fn kernel_supports_landlock_abi_at_least_6() {
        let abi = query_abi().expect("Landlock must be available on this kernel");
        assert!(
            abi >= MIN_LANDLOCK_ABI,
            "expected Landlock ABI >= {MIN_LANDLOCK_ABI}, got {abi}"
        );
        assert_eq!(handled_fs_for_abi(abi), 0xffff);
        assert_eq!(handled_net_for_abi(abi), NET_BIND_TCP | NET_CONNECT_TCP);
        assert_eq!(
            scoped_for_abi(abi),
            SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL
        );
    }
}
