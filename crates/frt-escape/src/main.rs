//! `frt-escape`: hostile sandbox breakout test binary and broker startup self-check.
//!
//! Modes:
//! - `--quick`              Fast subset of every category (< 100 ms), run at broker startup.
//! - `--full`               Complete App breakout suite + every disallowed syscall `0..=470`.
//! - `--jit`                App+JIT suite: verifies runtime code gen succeeds and everything else fails.
//! - `--store`              Store-profile breakout suite: verifies zero network and isolation to `/db`.
//! - `--sync`               Breakout suite of the sync service, which has UDP and its own folder.
//! - `--sync-quick`         Without the calls that are not in the list, run at broker startup.
//! - `--server`             Server-profile self-locked breakout suite: verifies data-dir + UDP/TCP work while other files, execve, forbidden sockets, and disallowed syscalls fail.
//! - `--server-x32` / `--server-int80`  Self-lock `Profile::Server` then invoke x32 / `int 0x80`.
//! - `--ui`                 The UI service after it has locked itself: no other files, connections or programs.
//! - `--ui-x32` / `--ui-int80`  The same, then x32 / `int 0x80`.
//! - `--layer <name>`       Per-layer verification (`namespaces|mounts|landlock|mdwe|seccomp`).
//! - `--x32` / `--int80`    Invoke x32 or 32-bit `int 0x80` syscall (expected to die with `SIGSYS`).
//! - `--limit-threads`      Spawn threads until `TasksMax` blocks creation.
//! - `--limit-memory`       Allocate past `MemoryMax` until OOM-killed.
//! - `--limit-cpu <ms>`     Spin CPU for `<ms>` ms and print iteration count (for `CPUWeight` check).
//! - `--ordinary-workload`  Verify a realistic threaded/epoll/IPC Rust app runs unchanged.
//! - `--check-memfd-exec-caveat`  Verify Decision D5's documented writable-`memfd` `PROT_EXEC` boundary.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod attacks;
mod sync;
mod syscalls;

use std::env;
use std::path::PathBuf;
use std::process;

use frt_sandbox::Profile;

use attacks::{AttackContext, Report};

enum Mode {
    Quick,
    Full,
    Jit,
    Store,
    Sync,
    SyncQuick,
    Server,
    ServerX32,
    ServerInt80,
    Ui,
    UiX32,
    UiInt80,
    Layer(String),
    X32,
    Int80,
    Uretprobe,
    LimitThreads,
    LimitMemory,
    LimitCpu(u64),
    OrdinaryWorkload,
    CheckMemfdExecCaveat,
}

fn parse_args() -> Result<(Mode, AttackContext), String> {
    let mut iter = env::args().skip(1);
    let mut mode: Option<Mode> = None;
    let mut ctx = AttackContext {
        channel_fd: 3,
        ..AttackContext::default()
    };

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--quick" => mode = Some(Mode::Quick),
            "--full" => mode = Some(Mode::Full),
            "--jit" => mode = Some(Mode::Jit),
            "--store" => mode = Some(Mode::Store),
            "--sync" => mode = Some(Mode::Sync),
            "--sync-quick" => mode = Some(Mode::SyncQuick),
            "--server" => mode = Some(Mode::Server),
            "--server-x32" => mode = Some(Mode::ServerX32),
            "--server-int80" => mode = Some(Mode::ServerInt80),
            "--ui" => mode = Some(Mode::Ui),
            "--ui-x32" => mode = Some(Mode::UiX32),
            "--ui-int80" => mode = Some(Mode::UiInt80),
            "--data-dir" => {
                ctx.data_dir = Some(PathBuf::from(
                    iter.next()
                        .ok_or_else(|| "missing --data-dir value".to_owned())?,
                ));
            }
            "--layer" => {
                let name = iter
                    .next()
                    .ok_or_else(|| "missing layer name after --layer".to_owned())?;
                mode = Some(Mode::Layer(name));
            }
            "--x32" => mode = Some(Mode::X32),
            "--int80" => mode = Some(Mode::Int80),
            "--uretprobe" => mode = Some(Mode::Uretprobe),
            "--limit-threads" => mode = Some(Mode::LimitThreads),
            "--limit-memory" => mode = Some(Mode::LimitMemory),
            "--limit-cpu" => {
                let ms = iter
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(500);
                mode = Some(Mode::LimitCpu(ms));
            }
            "--ordinary-workload" => mode = Some(Mode::OrdinaryWorkload),
            "--check-memfd-exec-caveat" => mode = Some(Mode::CheckMemfdExecCaveat),
            "--host-pid" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "missing --host-pid value".to_owned())?;
                ctx.host_pid = Some(v.parse().map_err(|_| "invalid --host-pid".to_owned())?);
            }
            "--abstract-sock" => {
                ctx.abstract_sock = Some(
                    iter.next()
                        .ok_or_else(|| "missing --abstract-sock value".to_owned())?,
                );
            }
            "--host-tcp-port" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "missing --host-tcp-port value".to_owned())?;
                ctx.host_tcp_port = Some(
                    v.parse()
                        .map_err(|_| "invalid --host-tcp-port".to_owned())?,
                );
            }
            "--channel-fd" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "missing --channel-fd value".to_owned())?;
                ctx.channel_fd = v.parse().map_err(|_| "invalid --channel-fd".to_owned())?;
            }
            "--ro-fd" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "missing --ro-fd value".to_owned())?;
                ctx.ro_fd = Some(v.parse().map_err(|_| "invalid --ro-fd".to_owned())?);
            }
            "--sealed-fd" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "missing --sealed-fd value".to_owned())?;
                ctx.sealed_fd = Some(v.parse().map_err(|_| "invalid --sealed-fd".to_owned())?);
            }
            "--writable-memfd" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "missing --writable-memfd value".to_owned())?;
                ctx.writable_memfd = Some(
                    v.parse()
                        .map_err(|_| "invalid --writable-memfd".to_owned())?,
                );
            }
            "--other-exe" => {
                ctx.other_exe = Some(PathBuf::from(
                    iter.next()
                        .ok_or_else(|| "missing --other-exe value".to_owned())?,
                ));
            }
            "--symlink-path" => {
                ctx.symlink_path = Some(PathBuf::from(
                    iter.next()
                        .ok_or_else(|| "missing --symlink-path value".to_owned())?,
                ));
            }
            "--host-write-probe" => {
                ctx.host_write_probe =
                    Some(PathBuf::from(iter.next().ok_or_else(|| {
                        "missing --host-write-probe value".to_owned()
                    })?));
            }
            "--forbidden-dir" => {
                ctx.forbidden_dir = Some(PathBuf::from(
                    iter.next()
                        .ok_or_else(|| "missing --forbidden-dir value".to_owned())?,
                ));
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }

    let mode = mode.ok_or_else(|| {
        "missing mode (--quick | --full | --jit | --store | --sync | --server | --ui | --layer <name> | --x32 | --int80 | \
         --limit-threads | --limit-memory | --limit-cpu <ms> | --ordinary-workload | \
         --check-memfd-exec-caveat)"
            .to_owned()
    })?;
    Ok((mode, ctx))
}

fn finish_report(label: &str, report: Report) -> ! {
    if report.breakouts.is_empty() {
        println!(
            "frt-escape [{label}]: OK ({} attempts blocked, 0 breakouts)",
            report.blocked
        );
        process::exit(0);
    } else {
        eprintln!(
            "frt-escape [{label}]: FAILED ({} breakouts, {} blocked):",
            report.breakouts.len(),
            report.blocked
        );
        for b in &report.breakouts {
            eprintln!("  BREAKOUT: {b}");
        }
        process::exit(1);
    }
}

fn lock_as_ui(label: &str) {
    if let Err(e) = frt_sandbox::apply_ui_sandbox() {
        eprintln!("frt-escape [{label}]: apply_ui_sandbox failed: {e}");
        process::exit(2);
    }
}

fn main() {
    let (mode, ctx) = match parse_args() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("frt-escape: {e}");
            process::exit(2);
        }
    };

    match mode {
        Mode::X32 => syscalls::trigger_x32(),
        Mode::Int80 => syscalls::trigger_int80(),
        Mode::Uretprobe => syscalls::trigger_uretprobe(),
        Mode::LimitThreads => process::exit(attacks::run_limit_threads()),
        Mode::LimitMemory => process::exit(attacks::run_limit_memory()),
        Mode::LimitCpu(ms) => process::exit(attacks::run_limit_cpu(ms)),
        Mode::OrdinaryWorkload => match attacks::run_ordinary_workload(ctx.channel_fd) {
            Ok(()) => {
                println!("frt-escape [ordinary-workload]: OK");
                process::exit(0);
            }
            Err(e) => {
                eprintln!("frt-escape [ordinary-workload]: FAILED: {e}");
                process::exit(1);
            }
        },
        Mode::CheckMemfdExecCaveat => {
            let Some(mfd) = ctx.writable_memfd else {
                eprintln!("frt-escape: --check-memfd-exec-caveat requires --writable-memfd <fd>");
                process::exit(2);
            };
            match attacks::check_memfd_exec_caveat(mfd) {
                Ok(v) => {
                    println!("memfd-exec-caveat-executed={v}");
                    process::exit(0);
                }
                Err(e) => {
                    println!("memfd-exec-caveat-blocked={e}");
                    process::exit(1);
                }
            }
        }
        Mode::Quick => {
            let mut report = Report::default();
            // Empty environment check.
            report.expect_fail(
                "env must be empty",
                env::vars_os().count() != 0,
                "inherited environment variables",
            );
            attacks::attack_network(&ctx, &mut report);
            attacks::attack_files(&ctx, Profile::App, &mut report);
            attacks::attack_processes(&ctx, &mut report);
            attacks::attack_handles(&ctx, Profile::App, &mut report);
            attacks::attack_memory(&ctx, Profile::App, &mut report);
            syscalls::quick_syscall_sample(&mut report);
            finish_report("quick", report);
        }
        Mode::Full => {
            let mut report = Report::default();
            report.expect_fail(
                "env must be empty",
                env::vars_os().count() != 0,
                "inherited environment variables",
            );
            attacks::attack_network(&ctx, &mut report);
            attacks::attack_files(&ctx, Profile::App, &mut report);
            attacks::attack_processes(&ctx, &mut report);
            attacks::attack_handles(&ctx, Profile::App, &mut report);
            attacks::attack_memory(&ctx, Profile::App, &mut report);
            syscalls::sweep_disallowed_syscalls(Profile::App, &mut report);
            finish_report("full", report);
        }
        Mode::Jit => {
            let mut report = Report::default();
            report.expect_fail(
                "env must be empty",
                env::vars_os().count() != 0,
                "inherited environment variables",
            );
            attacks::attack_network(&ctx, &mut report);
            attacks::attack_files(&ctx, Profile::AppJit, &mut report);
            attacks::attack_processes(&ctx, &mut report);
            attacks::attack_handles(&ctx, Profile::AppJit, &mut report);
            attacks::attack_memory(&ctx, Profile::AppJit, &mut report);
            syscalls::sweep_disallowed_syscalls(Profile::AppJit, &mut report);
            finish_report("jit", report);
        }
        Mode::Store => {
            let mut report = Report::default();
            report.expect_fail(
                "env must be empty",
                env::vars_os().count() != 0,
                "inherited environment variables",
            );
            attacks::attack_network(&ctx, &mut report);
            attacks::attack_files(&ctx, Profile::Store, &mut report);
            attacks::attack_processes(&ctx, &mut report);
            attacks::attack_handles(&ctx, Profile::Store, &mut report);
            attacks::attack_memory(&ctx, Profile::Store, &mut report);
            syscalls::sweep_disallowed_syscalls(Profile::Store, &mut report);
            finish_report("store", report);
        }
        Mode::Sync | Mode::SyncQuick => {
            let mut report = Report::default();
            report.expect_fail(
                "env must be empty",
                env::vars_os().count() != 0,
                "inherited environment variables",
            );
            sync::attack(&ctx, &mut report);
            if matches!(mode, Mode::Sync) {
                syscalls::sweep_disallowed_syscalls(Profile::Sync, &mut report);
            }
            finish_report("sync", report);
        }
        Mode::Server => {
            let self_exe = env::current_exe().ok();
            let data_dir = ctx.data_dir.clone().unwrap_or_else(|| {
                let dir = PathBuf::from(format!("/var/tmp/frt-escape-server-{}", process::id()));
                let _ = std::fs::create_dir_all(&dir);
                dir
            });
            if let Err(e) = frt_sandbox::apply_server_sandbox(&data_dir) {
                eprintln!("frt-escape [server]: apply_server_sandbox failed: {e}");
                process::exit(1);
            }
            let mut report = Report::default();
            attacks::attack_server(&ctx, &data_dir, self_exe.as_deref(), &mut report);
            syscalls::sweep_disallowed_syscalls(Profile::Server, &mut report);
            finish_report("server", report);
        }
        Mode::ServerX32 => {
            let data_dir = ctx.data_dir.clone().unwrap_or_else(|| {
                let dir = PathBuf::from(format!("/var/tmp/frt-escape-srv-x32-{}", process::id()));
                let _ = std::fs::create_dir_all(&dir);
                dir
            });
            if let Err(e) = frt_sandbox::apply_server_sandbox(&data_dir) {
                eprintln!("frt-escape [server-x32]: apply_server_sandbox failed: {e}");
                process::exit(2);
            }
            syscalls::trigger_x32();
        }
        Mode::ServerInt80 => {
            let data_dir = ctx.data_dir.clone().unwrap_or_else(|| {
                let dir = PathBuf::from(format!("/var/tmp/frt-escape-srv-int80-{}", process::id()));
                let _ = std::fs::create_dir_all(&dir);
                dir
            });
            if let Err(e) = frt_sandbox::apply_server_sandbox(&data_dir) {
                eprintln!("frt-escape [server-int80]: apply_server_sandbox failed: {e}");
                process::exit(2);
            }
            syscalls::trigger_int80();
        }
        Mode::Ui => {
            let self_exe = env::current_exe().ok();
            // `_other_end` stays open, as the desktop does.
            let (desktop, _other_end) = match std::os::unix::net::UnixStream::pair() {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("frt-escape [ui]: no connection to begin with: {e}");
                    process::exit(2);
                }
            };
            lock_as_ui("ui");
            let mut report = Report::default();
            attacks::attack_ui(&ctx, desktop, self_exe.as_deref(), &mut report);
            syscalls::sweep_disallowed_syscalls(Profile::Ui, &mut report);
            finish_report("ui", report);
        }
        Mode::UiX32 => {
            lock_as_ui("ui-x32");
            syscalls::trigger_x32();
        }
        Mode::UiInt80 => {
            lock_as_ui("ui-int80");
            syscalls::trigger_int80();
        }
        Mode::Layer(layer) => {
            let mut report = Report::default();
            attacks::attack_layer(&layer, &ctx, &mut report);
            finish_report(&format!("layer:{layer}"), report);
        }
    }
}
