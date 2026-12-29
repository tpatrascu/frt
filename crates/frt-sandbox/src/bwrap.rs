//! `bubblewrap` verification (CVE-2026-41163 setuid refusal, CVE-2026-87766 version warning) and
//! minimal-mount command-line builder.
//!
//! Mounts ONLY into a fresh empty root with `/usr/lib` (plus `/usr/lib64` if present),
//! `/etc/ld.so.cache`, `/dev/null`, `/frt-launch`, and either `/app` (read-only) or
//! `/store/bin/store` + `/db` (for stores), or `/net/bin/net` + `/sync` (for the sync service). Never mounts `/usr/bin`, `/proc`, `/home`, full
//! `/dev`, or anything beneath a writable directory, and remounts `/` read-only so `/tmp` and
//! `/` are read-only even before Landlock runs.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::profiles::Profile;

/// Default location of `bubblewrap` on Linux distributions.
pub const DEFAULT_BWRAP_PATH: &str = "/usr/bin/bwrap";

/// Upstream `bubblewrap` version fixing CVE-2026-87766.
pub const MIN_UNWARNED_BWRAP_VERSION: BwrapVersion = BwrapVersion {
    major: 0,
    minor: 12,
    patch: 0,
};

/// Parsed semantic version of `bubblewrap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BwrapVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl fmt::Display for BwrapVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Verified metadata for a `bwrap` binary.
#[derive(Debug, Clone)]
pub struct BwrapInfo {
    pub path: PathBuf,
    pub version: BwrapVersion,
    pub warnings: Vec<String>,
}

/// Errors refusing to run `bubblewrap`.
#[derive(Debug)]
pub enum BwrapError {
    NotFound { path: PathBuf, source: io::Error },
    NotRegularFile { path: PathBuf },
    SetuidOrSetgid { path: PathBuf, mode: u32 },
    VersionExecFailed { path: PathBuf, source: io::Error },
    VersionParseFailed { path: PathBuf, output: String },
}

impl fmt::Display for BwrapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { path, source } => {
                write!(f, "bwrap not found at {}: {source}", path.display())
            }
            Self::NotRegularFile { path } => {
                write!(f, "bwrap path {} is not a regular file", path.display())
            }
            Self::SetuidOrSetgid { path, mode } => write!(
                f,
                "refusing to run {} because setuid/setgid bit is set (mode {:04o}; CVE-2026-41163)",
                path.display(),
                mode & 0o7777
            ),
            Self::VersionExecFailed { path, source } => {
                write!(f, "failed to run `{} --version`: {source}", path.display())
            }
            Self::VersionParseFailed { path, output } => write!(
                f,
                "could not parse `{} --version` output: {:?}",
                path.display(),
                output
            ),
        }
    }
}

impl std::error::Error for BwrapError {}

/// Parse `"bubblewrap 0.11.1"` (or `"bubblewrap 0.12.0-rc1"`) into [`BwrapVersion`].
pub fn parse_bwrap_version(output: &str) -> Option<BwrapVersion> {
    let token = output
        .split_whitespace()
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    let mut parts = token.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch_raw = parts.next().unwrap_or("0");
    let patch_digits: String = patch_raw
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let patch = if patch_digits.is_empty() {
        0
    } else {
        patch_digits.parse::<u32>().ok()?
    };
    Some(BwrapVersion {
        major,
        minor,
        patch,
    })
}

/// Inspect `bwrap_path`: refuse if setuid/setgid is set (CVE-2026-41163), parse version, and
/// record a warning if `< 0.12.0` (CVE-2026-87766).
pub fn check_bwrap(bwrap_path: &Path) -> Result<BwrapInfo, BwrapError> {
    // Follow symlinks so a symlink to a setuid binary is caught too.
    let meta = fs::metadata(bwrap_path).map_err(|source| BwrapError::NotFound {
        path: bwrap_path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Err(BwrapError::NotRegularFile {
            path: bwrap_path.to_path_buf(),
        });
    }
    let mode = meta.mode();
    if (mode & (libc::S_ISUID | libc::S_ISGID)) != 0 {
        return Err(BwrapError::SetuidOrSetgid {
            path: bwrap_path.to_path_buf(),
            mode,
        });
    }

    let out = Command::new(bwrap_path)
        .arg("--version")
        .output()
        .map_err(|source| BwrapError::VersionExecFailed {
            path: bwrap_path.to_path_buf(),
            source,
        })?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() {
        return Err(BwrapError::VersionParseFailed {
            path: bwrap_path.to_path_buf(),
            output: format!(
                "exit {}: {} {}",
                out.status,
                text,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    let version = parse_bwrap_version(&text).ok_or_else(|| BwrapError::VersionParseFailed {
        path: bwrap_path.to_path_buf(),
        output: text,
    })?;

    let mut warnings = Vec::new();
    if version < MIN_UNWARNED_BWRAP_VERSION {
        warnings.push(format!(
            "bubblewrap {version} is older than {MIN_UNWARNED_BWRAP_VERSION} (CVE-2026-87766); \
             FRT mitigates this by mounting only into a fresh empty root and never beneath \
             writable paths"
        ));
    }

    Ok(BwrapInfo {
        path: bwrap_path.to_path_buf(),
        version,
        warnings,
    })
}

/// What application or service files are mounted into the sandbox's fresh empty root.
#[derive(Debug, Clone)]
pub enum MountLayout {
    /// Read-only application package directory mounted at `/app`.
    AppPackage {
        package_dir: PathBuf,
        /// Target executable path inside the sandbox (normally `/app/bin/app`).
        target_in_sandbox: PathBuf,
    },
    /// Single host binary mounted read-only at `/app/bin/app` (used by `frt-escape` and tests).
    AppBinary { host_binary: PathBuf },
    /// Store service: binary mounted read-only at `/store/bin/store` and database folder mounted
    /// read-write at `/db`.
    Store {
        host_binary: PathBuf,
        db_dir: PathBuf,
    },
    /// Sync service: binary mounted read-only at `/net/bin/net` and its own folder mounted
    /// read-write at `/sync`. The only one that keeps the network of the computer.
    Sync {
        host_binary: PathBuf,
        sync_dir: PathBuf,
    },
}

impl MountLayout {
    /// Target executable path as seen inside the sandbox.
    #[must_use]
    pub fn target_in_sandbox(&self) -> &Path {
        match self {
            Self::AppPackage {
                target_in_sandbox, ..
            } => target_in_sandbox.as_path(),
            Self::AppBinary { .. } => Path::new("/app/bin/app"),
            Self::Store { .. } => Path::new("/store/bin/store"),
            Self::Sync { .. } => Path::new("/net/bin/net"),
        }
    }

    /// Read-only directories inside the sandbox to pass to `frt-launch --ro-dir`.
    #[must_use]
    pub fn landlock_ro_dirs(&self) -> Vec<PathBuf> {
        match self {
            Self::AppPackage { .. } | Self::AppBinary { .. } => vec![PathBuf::from("/app")],
            Self::Store { .. } | Self::Sync { .. } => Vec::new(),
        }
    }

    /// Read-write directories inside the sandbox to pass to `frt-launch --rw-dir`.
    #[must_use]
    pub fn landlock_rw_dirs(&self) -> Vec<PathBuf> {
        match self {
            Self::AppPackage { .. } | Self::AppBinary { .. } => Vec::new(),
            Self::Store { .. } => vec![PathBuf::from("/db")],
            Self::Sync { .. } => vec![PathBuf::from("/sync")],
        }
    }
}

/// Complete specification for invoking `bwrap` + `/frt-launch`.
#[derive(Debug, Clone)]
pub struct BwrapSpec {
    pub bwrap_path: PathBuf,
    pub launch_bin: PathBuf,
    pub profile: Profile,
    pub layout: MountLayout,
    /// Highest inherited FD kept for the target process (e.g. `3` for one broker channel, `2` for
    /// stdio only).
    pub max_keep_fd: u32,
    /// Optional bootstrap FD passed to `frt-launch --boot-fd` for `SECCOMP_RET_USER_NOTIF`
    /// listener handoff.
    pub boot_fd: Option<i32>,
    /// Extra read-only `(host_path, sandbox_path)` bind mounts (for tests, e.g. `/other/true`).
    /// Never permitted beneath `/db` or `/sync`.
    pub extra_ro_binds: Vec<(PathBuf, PathBuf)>,
    /// Arguments passed to the target executable inside the sandbox.
    pub target_args: Vec<OsString>,
}

/// Append FRT's mandatory namespace, capability, lifetime, environment, and session isolation
/// flags for `bubblewrap`.
///
/// Exposed publicly so single-layer namespace tests invoke the exact same flags used in
/// production (avoiding drift and ensuring any missing flag breaks layer tests immediately).
pub fn append_namespace_args(args: &mut Vec<OsString>) {
    for flag in [
        "--unshare-all",
        "--unshare-user",
        "--disable-userns",
        "--cap-drop",
        "ALL",
        "--die-with-parent",
        "--clearenv",
        "--new-session",
    ] {
        args.push(OsString::from(flag));
    }
}

/// Append FRT's minimal read-only root base mounts (`/usr/lib`, conditional `/usr/lib64`,
/// `/lib`/`/lib64` symlinks, `/etc/ld.so.cache`, empty `/tmp`, minimal `/dev/null`).
///
/// Exposed publicly so single-layer mount tests invoke the exact same mount layout used in
/// production.
pub fn append_minimal_base_mounts(args: &mut Vec<OsString>) {
    let push_s = |v: &mut Vec<OsString>, s: &str| v.push(OsString::from(s));

    push_s(args, "--ro-bind");
    push_s(args, "/usr/lib");
    push_s(args, "/usr/lib");
    push_s(args, "--symlink");
    push_s(args, "usr/lib");
    push_s(args, "/lib");

    if Path::new("/usr/lib64").exists() {
        push_s(args, "--ro-bind");
        push_s(args, "/usr/lib64");
        push_s(args, "/usr/lib64");
        push_s(args, "--symlink");
        push_s(args, "usr/lib64");
        push_s(args, "/lib64");
    }

    if Path::new("/etc/ld.so.cache").exists() {
        push_s(args, "--ro-bind");
        push_s(args, "/etc/ld.so.cache");
        push_s(args, "/etc/ld.so.cache");
    }

    push_s(args, "--dir");
    push_s(args, "/tmp");
    push_s(args, "--dir");
    push_s(args, "/dev");
    push_s(args, "--dev-bind");
    push_s(args, "/dev/null");
    push_s(args, "/dev/null");
}

impl BwrapSpec {
    /// Build the exact `bwrap` argument list (excluding argv[0] = `bwrap_path`).
    pub fn build_args(&self) -> io::Result<Vec<OsString>> {
        let invalid = |text: &str| Err(io::Error::new(io::ErrorKind::InvalidInput, text));
        let own_dir = match (self.profile, &self.layout) {
            (Profile::Store, MountLayout::Store { db_dir, .. }) => Some(db_dir),
            (Profile::Sync, MountLayout::Sync { sync_dir, .. }) => Some(sync_dir),
            (
                Profile::App | Profile::AppJit,
                MountLayout::AppPackage { .. } | MountLayout::AppBinary { .. },
            ) => None,
            (Profile::Server, _) => {
                return invalid(
                    "Profile::Server locks itself after start via apply_server_sandbox",
                );
            }
            _ => return invalid("this layout belongs to another profile"),
        };
        if let Some(dir) = own_dir
            && !dir.is_dir()
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} is not a directory", dir.display()),
            ));
        }

        // Enforce CVE-2026-87766 Rule 2: never mount anything beneath a writable directory.
        for (_host, sandbox) in &self.extra_ro_binds {
            // Compares whole names.
            if ["/db", "/sync"].iter().any(|own| sandbox.starts_with(own)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "refusing to mount {} beneath a writable directory (CVE-2026-87766)",
                        sandbox.display()
                    ),
                ));
            }
        }

        let mut args: Vec<OsString> = Vec::with_capacity(64);
        let push_s = |v: &mut Vec<OsString>, s: &str| v.push(OsString::from(s));
        let push_p = |v: &mut Vec<OsString>, p: &Path| v.push(p.as_os_str().to_os_string());

        // Namespace, capability, lifetime, environment, and session isolation.
        append_namespace_args(&mut args);
        if self.profile == Profile::Sync {
            // After `--unshare-all`, which it takes back for the network alone.
            push_s(&mut args, "--share-net");
        }

        // Fresh empty root with minimal shared libraries only — never `/usr/bin`, `/proc`,
        // `/home`, or full `/dev`.
        append_minimal_base_mounts(&mut args);

        // Launcher binary mounted read-only at `/frt-launch` (never granted execute in Landlock so
        // the target binary cannot re-exec it).
        push_s(&mut args, "--ro-bind");
        push_p(&mut args, &self.launch_bin);
        push_s(&mut args, "/frt-launch");

        // Layout-specific mounts.
        match &self.layout {
            MountLayout::AppPackage { package_dir, .. } => {
                push_s(&mut args, "--ro-bind");
                push_p(&mut args, package_dir);
                push_s(&mut args, "/app");
            }
            MountLayout::AppBinary { host_binary } => {
                push_s(&mut args, "--dir");
                push_s(&mut args, "/app");
                push_s(&mut args, "--dir");
                push_s(&mut args, "/app/bin");
                push_s(&mut args, "--ro-bind");
                push_p(&mut args, host_binary);
                push_s(&mut args, "/app/bin/app");
            }
            MountLayout::Store {
                host_binary,
                db_dir,
            } => {
                push_s(&mut args, "--dir");
                push_s(&mut args, "/store");
                push_s(&mut args, "--dir");
                push_s(&mut args, "/store/bin");
                push_s(&mut args, "--ro-bind");
                push_p(&mut args, host_binary);
                push_s(&mut args, "/store/bin/store");
                push_s(&mut args, "--bind");
                push_p(&mut args, db_dir);
                push_s(&mut args, "/db");
            }
            MountLayout::Sync {
                host_binary,
                sync_dir,
            } => {
                for dir in ["/net", "/net/bin"] {
                    push_s(&mut args, "--dir");
                    push_s(&mut args, dir);
                }
                push_s(&mut args, "--ro-bind");
                push_p(&mut args, host_binary);
                push_s(&mut args, "/net/bin/net");
                push_s(&mut args, "--bind");
                push_p(&mut args, sync_dir);
                push_s(&mut args, "/sync");
            }
        }

        for (host, sandbox) in &self.extra_ro_binds {
            push_s(&mut args, "--ro-bind");
            push_p(&mut args, host);
            push_p(&mut args, sandbox);
        }

        // Remount the synthetic root tmpfs read-only so `/`, `/tmp`, and `/dev` reject writes with
        // EROFS even before Landlock runs, while separate bind mounts (`/dev/null`, `/db`, `/sync`) retain
        // their own mount flags.
        push_s(&mut args, "--remount-ro");
        push_s(&mut args, "/");

        // Invoke `/frt-launch`.
        push_s(&mut args, "--");
        push_s(&mut args, "/frt-launch");
        push_s(&mut args, "--profile");
        push_s(&mut args, self.profile.as_str());
        push_s(&mut args, "--max-keep-fd");
        push_s(&mut args, &self.max_keep_fd.to_string());
        if let Some(bfd) = self.boot_fd {
            push_s(&mut args, "--boot-fd");
            push_s(&mut args, &bfd.to_string());
        }
        for dir in self.layout.landlock_ro_dirs() {
            push_s(&mut args, "--ro-dir");
            push_p(&mut args, &dir);
        }
        for dir in self.layout.landlock_rw_dirs() {
            push_s(&mut args, "--rw-dir");
            push_p(&mut args, &dir);
        }
        push_s(&mut args, "--");
        push_p(&mut args, self.layout.target_in_sandbox());
        args.extend(self.target_args.iter().cloned());

        Ok(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn parses_bwrap_version_strings() {
        assert_eq!(
            parse_bwrap_version("bubblewrap 0.11.1"),
            Some(BwrapVersion {
                major: 0,
                minor: 11,
                patch: 1
            })
        );
        assert_eq!(
            parse_bwrap_version("bubblewrap 0.12.0-rc1\n"),
            Some(BwrapVersion {
                major: 0,
                minor: 12,
                patch: 0
            })
        );
        assert_eq!(parse_bwrap_version("not a version"), None);
    }

    #[test]
    fn real_system_bwrap_passes_check_and_warns_below_0_12() {
        let info = check_bwrap(Path::new(DEFAULT_BWRAP_PATH))
            .expect("system /usr/bin/bwrap must pass check");
        if info.version < MIN_UNWARNED_BWRAP_VERSION {
            assert!(
                !info.warnings.is_empty(),
                "expected CVE-2026-87766 warning for bwrap {}",
                info.version
            );
        }
    }

    #[test]
    fn mock_setuid_binary_is_refused() {
        let dir = PathBuf::from(format!("/var/tmp/frt-setuid-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("bwrap");
        fs::write(&fake, b"#!/bin/sh\necho bubblewrap 0.12.0\n").unwrap();
        // Set mode 4755 (setuid bit on regular file owned by current user).
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o4755)).unwrap();

        let err = check_bwrap(&fake).expect_err("setuid bwrap must be refused");
        assert!(
            matches!(err, BwrapError::SetuidOrSetgid { .. }),
            "expected SetuidOrSetgid, got {err:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bwrap_spec_includes_all_mandatory_hardening_flags() {
        let spec = BwrapSpec {
            bwrap_path: PathBuf::from(DEFAULT_BWRAP_PATH),
            launch_bin: PathBuf::from("/usr/bin/true"),
            profile: Profile::App,
            layout: MountLayout::AppBinary {
                host_binary: PathBuf::from("/usr/bin/true"),
            },
            max_keep_fd: 3,
            boot_fd: Some(4),
            extra_ro_binds: Vec::new(),
            target_args: Vec::new(),
        };
        let args: Vec<String> = spec
            .build_args()
            .unwrap()
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for flag in [
            "--unshare-all",
            "--unshare-user",
            "--disable-userns",
            "--die-with-parent",
            "--clearenv",
            "--new-session",
        ] {
            assert!(
                args.iter().any(|a| a == flag),
                "missing mandatory bwrap flag {flag} in {args:?}"
            );
        }
        assert!(
            args.windows(2).any(|w| w == ["--cap-drop", "ALL"]),
            "missing mandatory `--cap-drop ALL` in {args:?}"
        );
        assert!(
            args.windows(2).any(|w| w == ["--remount-ro", "/"]),
            "missing mandatory `--remount-ro /` in {args:?}"
        );
    }

    #[test]
    fn only_the_sync_service_keeps_the_network_and_only_with_its_own_folder() {
        let binary = PathBuf::from("/usr/bin/true");
        let dir = PathBuf::from("/var/tmp");
        let app = MountLayout::AppBinary {
            host_binary: binary.clone(),
        };
        let store = MountLayout::Store {
            host_binary: binary.clone(),
            db_dir: dir.clone(),
        };
        let sync = MountLayout::Sync {
            host_binary: binary.clone(),
            sync_dir: dir,
        };
        let build = |profile, layout: &MountLayout, extra: &str| {
            let spec = BwrapSpec {
                bwrap_path: PathBuf::from(DEFAULT_BWRAP_PATH),
                launch_bin: binary.clone(),
                profile,
                layout: layout.clone(),
                max_keep_fd: 3,
                boot_fd: None,
                extra_ro_binds: vec![(binary.clone(), PathBuf::from(extra))],
                target_args: Vec::new(),
            };
            spec.build_args()
        };
        let keeps_network = |profile, layout| {
            let args = build(profile, layout, "/other").unwrap();
            let at = |flag: &str| args.iter().position(|arg| arg == flag);
            let all = at("--unshare-all").unwrap();
            at("--share-net").inspect(|&share| assert!(share > all))
        };
        assert!(keeps_network(Profile::Sync, &sync).is_some());
        assert!(keeps_network(Profile::App, &app).is_none());
        assert!(keeps_network(Profile::AppJit, &app).is_none());
        assert!(keeps_network(Profile::Store, &store).is_none());
        for (profile, layout) in [
            (Profile::App, &sync),
            (Profile::Store, &sync),
            (Profile::Sync, &app),
            (Profile::Sync, &store),
            (Profile::App, &store),
            (Profile::Store, &app),
        ] {
            assert!(build(profile, layout, "/other").is_err(), "{profile:?}");
        }
        assert!(build(Profile::Sync, &sync, "/sync/evil").is_err());
        assert!(build(Profile::Sync, &sync, "/synchronous").is_ok());
    }

    #[test]
    fn bwrap_spec_forbids_mounting_beneath_db() {
        let dir = PathBuf::from(format!("/var/tmp/frt-bwrap-db-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let spec = BwrapSpec {
            bwrap_path: PathBuf::from(DEFAULT_BWRAP_PATH),
            launch_bin: PathBuf::from("/usr/bin/true"),
            profile: Profile::Store,
            layout: MountLayout::Store {
                host_binary: PathBuf::from("/usr/bin/true"),
                db_dir: dir.clone(),
            },
            max_keep_fd: 3,
            boot_fd: Some(4),
            extra_ro_binds: vec![(PathBuf::from("/usr/bin/true"), PathBuf::from("/db/evil"))],
            target_args: Vec::new(),
        };
        assert!(spec.build_args().is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
