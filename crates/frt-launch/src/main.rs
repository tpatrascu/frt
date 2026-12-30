//! Minimal trusted launcher executed inside `bubblewrap` right before `execve` of an app or
//! service.
//!
//! Enforces every kernel restriction that `bubblewrap` does not set itself:
//! 1. `close_range` to drop any stray inherited file descriptors, and no core dumps
//! 2. `PR_SET_NO_NEW_PRIVS` + Landlock ABI 8 ruleset (`FS` + `NET` + `SCOPE`)
//! 3. `PR_SET_MDWE(PR_MDWE_REFUSE_EXEC_GAIN)` (unless `--profile app-jit`)
//! 4. Seccomp Filter 1 (`SECCOMP_FILTER_FLAG_NEW_LISTENER` when `--boot-fd` is set)
//! 5. Send listener FD over `--boot-fd`, wait for broker ack, close both FDs
//! 6. Seccomp Filter 2 (blocking `sendmsg` and `seccomp` for apps, `seccomp` for services)
//! 7. `execve(target, target_argv, [NULL])` with an empty environment
//!
//! No code of the target binary runs until all restrictions are active.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::env;
use std::ffi::{CString, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;

use frt_sandbox::bpf::{DefaultAction, build_filter1, build_filter2};
use frt_sandbox::landlock::{self, LandlockConfig};
use frt_sandbox::listener::send_listener_fd;
use frt_sandbox::{Profile, apply_mdwe_for_profile, close_fd_range, set_no_new_privs};

struct LaunchArgs {
    profile: Profile,
    max_keep_fd: u32,
    boot_fd: Option<i32>,
    ro_dirs: Vec<PathBuf>,
    rw_dirs: Vec<PathBuf>,
    target: PathBuf,
    target_args: Vec<OsString>,
    #[cfg(feature = "test-layer-bypass")]
    no_landlock: bool,
    #[cfg(feature = "test-layer-bypass")]
    no_mdwe: bool,
    #[cfg(feature = "test-layer-bypass")]
    no_seccomp: bool,
}

fn die(msg: &str) -> ! {
    // Write straight to stderr with a single syscall (works even after Filter 1 is active).
    let prefix = b"frt-launch: ";
    let nl = b"\n";
    unsafe {
        let _ = libc::write(2, prefix.as_ptr().cast(), prefix.len());
        let _ = libc::write(2, msg.as_ptr().cast(), msg.len());
        let _ = libc::write(2, nl.as_ptr().cast(), nl.len());
        libc::_exit(126);
    }
}

fn parse_args() -> Result<LaunchArgs, String> {
    let mut iter = env::args_os().skip(1);
    let mut profile: Option<Profile> = None;
    let mut max_keep_fd: u32 = 2;
    let mut boot_fd: Option<i32> = None;
    let mut ro_dirs: Vec<PathBuf> = Vec::new();
    let mut rw_dirs: Vec<PathBuf> = Vec::new();
    #[cfg(feature = "test-layer-bypass")]
    let (mut no_landlock, mut no_mdwe, mut no_seccomp) = (false, false, false);

    let mut target: Option<PathBuf> = None;
    let mut target_args: Vec<OsString> = Vec::new();

    while let Some(arg) = iter.next() {
        if arg == "--" {
            let t = iter
                .next()
                .ok_or_else(|| "missing target executable after `--`".to_owned())?;
            target = Some(PathBuf::from(t));
            target_args.extend(iter);
            break;
        }
        let s = arg
            .to_str()
            .ok_or_else(|| "non-UTF-8 launcher option".to_owned())?;
        match s {
            "--profile" => {
                let val = iter
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| "missing value for --profile".to_owned())?;
                let parsed = Profile::parse(&val).ok_or_else(|| {
                    format!("unknown profile `{val}` (expected app|app-jit|store|sync)")
                })?;
                if parsed == Profile::Server {
                    return Err(
                        "profile `server` locks itself after start via apply_server_sandbox"
                            .to_owned(),
                    );
                }
                profile = Some(parsed);
            }
            "--max-keep-fd" => {
                let val = iter
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| "missing value for --max-keep-fd".to_owned())?;
                max_keep_fd = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --max-keep-fd `{val}`"))?;
                if max_keep_fd < 2 {
                    return Err("--max-keep-fd must be at least 2".to_owned());
                }
            }
            "--boot-fd" => {
                let val = iter
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| "missing value for --boot-fd".to_owned())?;
                let fd = val
                    .parse::<i32>()
                    .map_err(|_| format!("invalid --boot-fd `{val}`"))?;
                if fd <= 2 {
                    return Err("--boot-fd must be greater than 2".to_owned());
                }
                boot_fd = Some(fd);
            }
            "--ro-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing path for --ro-dir".to_owned())?;
                ro_dirs.push(PathBuf::from(val));
            }
            "--rw-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing path for --rw-dir".to_owned())?;
                rw_dirs.push(PathBuf::from(val));
            }
            #[cfg(feature = "test-layer-bypass")]
            "--no-landlock" => no_landlock = true,
            #[cfg(feature = "test-layer-bypass")]
            "--no-mdwe" => no_mdwe = true,
            #[cfg(feature = "test-layer-bypass")]
            "--no-seccomp" => no_seccomp = true,
            other => return Err(format!("unknown option `{other}`")),
        }
    }

    let profile = profile.ok_or_else(|| "missing required --profile".to_owned())?;
    let target = target.ok_or_else(|| "missing `-- <target>`".to_owned())?;
    if let Some(bfd) = boot_fd
        && (bfd as u32) <= max_keep_fd
    {
        return Err(format!(
            "--boot-fd ({bfd}) must be greater than --max-keep-fd ({max_keep_fd})"
        ));
    }

    Ok(LaunchArgs {
        profile,
        max_keep_fd,
        boot_fd,
        ro_dirs,
        rw_dirs,
        target,
        target_args,
        #[cfg(feature = "test-layer-bypass")]
        no_landlock,
        #[cfg(feature = "test-layer-bypass")]
        no_mdwe,
        #[cfg(feature = "test-layer-bypass")]
        no_seccomp,
    })
}

fn close_stray_fds(max_keep_fd: u32, boot_fd: Option<i32>) -> Result<(), String> {
    match boot_fd {
        Some(bfd) => {
            let bfd_u = bfd as u32;
            // Close any gap between max_keep_fd and boot_fd, then everything above boot_fd.
            if bfd_u > max_keep_fd + 1 {
                close_fd_range(max_keep_fd + 1, bfd_u - 1)
                    .map_err(|e| format!("close_range gap failed: {e}"))?;
            }
            if bfd_u < u32::MAX {
                close_fd_range(bfd_u + 1, u32::MAX)
                    .map_err(|e| format!("close_range tail failed: {e}"))?;
            }
        }
        None => {
            if max_keep_fd < u32::MAX {
                close_fd_range(max_keep_fd + 1, u32::MAX)
                    .map_err(|e| format!("close_range failed: {e}"))?;
            }
        }
    }
    Ok(())
}

/// Keep the memory of a crashed process inside the sandbox. If the system pipes core dumps to a
/// program, a limit of 0 does not stop it, but 1 does (`core(5)`). It would also hold up the end of
/// the process by about 0.1 s.
fn disable_core_dumps() -> Result<(), String> {
    let one = libc::rlimit {
        rlim_cur: 1,
        rlim_max: 1,
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &one) } == 0 {
        return Ok(());
    }
    match std::io::Error::last_os_error() {
        // The administrator has set a hard limit of 0, which cannot be raised.
        e if e.raw_os_error() == Some(libc::EPERM) => Ok(()),
        e => Err(format!("setrlimit(RLIMIT_CORE) failed: {e}")),
    }
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => die(&msg),
    };
    if let Err(msg) = disable_core_dumps() {
        die(&msg);
    }

    // Pre-build all CStrings, argv pointers, and BPF programs BEFORE installing any filters so
    // the critical section between Filter 1 and `execve` performs zero heap allocations.
    let target_cstr = CString::new(args.target.as_os_str().as_bytes())
        .unwrap_or_else(|_| die("target path contains NUL"));
    let mut argv_cstrs = Vec::with_capacity(1 + args.target_args.len());
    argv_cstrs.push(target_cstr.clone());
    for a in &args.target_args {
        let cs =
            CString::new(a.as_os_str().as_bytes()).unwrap_or_else(|_| die("argv contains NUL"));
        argv_cstrs.push(cs);
    }
    let mut argv_ptrs: Vec<*const libc::c_char> = argv_cstrs.iter().map(|s| s.as_ptr()).collect();
    argv_ptrs.push(ptr::null());
    let empty_envp: [*const libc::c_char; 1] = [ptr::null()];

    let use_listener = args.boot_fd.is_some();
    let filter1 = build_filter1(
        args.profile,
        if use_listener {
            DefaultAction::UserNotif
        } else {
            DefaultAction::ErrnoEperm
        },
        use_listener,
    );
    let filter2 = build_filter2(args.profile);

    // 1. Close every stray file descriptor above keep_fds / boot_fd.
    if let Err(e) = close_stray_fds(args.max_keep_fd, args.boot_fd) {
        die(&e);
    }

    // 2. Ensure PR_SET_NO_NEW_PRIVS is set before Landlock, MDWE, and seccomp.
    if let Err(e) = set_no_new_privs() {
        die(&format!("PR_SET_NO_NEW_PRIVS failed: {e}"));
    }

    // 3. Install Landlock ABI 8 ruleset.
    #[cfg(feature = "test-layer-bypass")]
    let apply_landlock = !args.no_landlock;
    #[cfg(not(feature = "test-layer-bypass"))]
    let apply_landlock = true;
    if apply_landlock {
        let ll_cfg = LandlockConfig {
            profile: args.profile,
            target_exe: args.target.clone(),
            read_only_dirs: args.ro_dirs.clone(),
            read_write_dirs: args.rw_dirs.clone(),
            include_system_paths: true,
        };
        if let Err(e) = landlock::apply(&ll_cfg) {
            die(&format!("landlock apply failed: {e}"));
        }
    }

    // 4. Enable PR_SET_MDWE unless profile allows JIT (or test bypass).
    #[cfg(feature = "test-layer-bypass")]
    let run_mdwe = !args.no_mdwe;
    #[cfg(not(feature = "test-layer-bypass"))]
    let run_mdwe = true;
    if run_mdwe && let Err(e) = apply_mdwe_for_profile(args.profile) {
        die(&format!("PR_SET_MDWE failed: {e}"));
    }

    // 5 & 6. Install seccomp Filter 1 (+ listener handoff + Filter 2 when `--boot-fd` is set).
    #[cfg(feature = "test-layer-bypass")]
    let apply_seccomp = !args.no_seccomp;
    #[cfg(not(feature = "test-layer-bypass"))]
    let apply_seccomp = true;
    if apply_seccomp {
        if let Some(boot_fd) = args.boot_fd {
            let lfd = match filter1.install_with_listener() {
                Ok(fd) => fd,
                Err(_) => die("seccomp Filter 1 (NEW_LISTENER) failed"),
            };
            if send_listener_fd(boot_fd, lfd).is_err() {
                unsafe {
                    libc::close(lfd);
                    libc::close(boot_fd);
                }
                die("listener FD handoff failed");
            }
            unsafe {
                libc::close(lfd);
                libc::close(boot_fd);
            }
            if filter2.install(0).is_err() {
                die("seccomp Filter 2 failed");
            }
        } else if filter1.install(0).is_err() {
            die("seccomp Filter 1 failed");
        }
    } else if let Some(boot_fd) = args.boot_fd {
        unsafe {
            libc::close(boot_fd);
        }
    }

    // 7. Execute the target binary with an empty environment.
    unsafe {
        libc::execve(
            target_cstr.as_ptr(),
            argv_ptrs.as_ptr(),
            empty_envp.as_ptr(),
        );
    }
    die("execve failed");
}
