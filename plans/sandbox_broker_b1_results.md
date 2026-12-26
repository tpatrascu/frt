# Results: sandbox and broker, step B1

Belongs to the [plan](sandbox_broker_b1_plan.md) and the [sandbox](../specs/frt_sandbox.md) and [broker](../specs/frt_broker.md) specifications. Covers phases A through G on Linux `7.0.0-56-generic` (Ubuntu 26.04, `x86_64`, AMD Ryzen 7 1700X 16-vCPU VM), systemd `259.9`, `bubblewrap 0.11.1`, `kernel.apparmor_restrict_unprivileged_userns = 1`, Rust `1.100.1`, with **zero new external crates** beyond `Cargo.lock` (`frt-sandbox`, `frt-launch`, and `frt-escape` depend only on `libc 0.2.192`).

## Decision

**Keep the B1 design as built; proceed to B2 without architectural changes.** Every design gate in section 11.6 of the [plan](sandbox_broker_b1_plan.md#11-g--measure-and-decide) passed with comfortable margin:

| Gate | Requirement | Measured (release, idle host) | Verdict |
| --- | --- | --- | --- |
| `frt-escape --quick` at broker startup | <= 500 ms (100 ms target) | **49.3 ms** median, 70.9 ms max (40 runs) | Pass |
| Full app sandbox launch (`systemd-run --scope` + `bwrap` + `frt-launch` + listener handoff) | <= 100 ms median | **48.8 ms** median, 74.7 ms max (40 runs) | Pass (`systemd-run` stays; no D-Bus crate needed yet) |
| Hostile refused-syscall flooder vs honest app | <= 5 ms delay | **34 µs** median, **58 µs** p95, **3.75 ms** max (200 calls × 5 runs); flooder killed at 1,001 calls | Pass |
| Idle wakeups (broker + 1 idle app + 1 idle store, 60 s) | 0 wakeups, 0 ns CPU | **0 wakeups, 0 ns CPU** across all **15 threads** (1 broker + 4 app + 10 store) | Pass |
| Breakouts in `frt-escape` (`--full`, `--jit`, `--store`, single-layer) | 0 breakouts | **0 breakouts** (470/470 blocked in App, 467/467 in AppJit + JIT executed, 447/447 in Store, 6/6 single-layer tests passed) | Pass |

## A — Single-source syscall profiles and BPF filter builder

**Done** in commit `216bbf7`. New crate: `crates/frt-sandbox` (`libc` only).

| Exit check | Result |
| --- | --- |
| Single-source `profiles.rs` (`Profile::App`, `Profile::AppJit`, `Profile::Store`) with reasons, `disallowed_syscalls`, and doc generation | Passed (`doc_check.rs`: 54 exact unconditional calls in `App`/`AppJit`, zero duplicates, non-empty reasons, generated Markdown verified) |
| Direct x86_64 classic BPF compiler (`bpf.rs`, no `libseccomp`) | Passed: `AUDIT_ARCH_X86_64` kill, x32 bit (`0x4000_0000`) kill, `clone3 -> ENOSYS`, thread-only `clone` (`arg0_hi == 0`, `CLONE_THREAD` required, all `CLONE_NEW*`/`CLONE_PTRACE`/`CLONE_UNTRACED`/`CLONE_VFORK`/`CLONE_PARENT`/`CLONE_PIDFD` rejected), MDWE `mmap(W+X)`/`mprotect(X) -> EACCES` |
| Two stacked filters (`build_filter1` + `build_filter2`) | Passed: Filter 2 is 5 instructions for `App`/`AppJit` (`sendmsg` + `seccomp -> EPERM`) and 4 instructions for `Store` (`seccomp -> EPERM`) |
| In-process BPF simulator across syscalls `0..=500`, foreign archs, x32, every `clone` flag bit, and `mmap`/`mprotect` masks | Passed: stacked Filter 1 + Filter 2 agrees with `profiles.rs` and `disallowed_syscalls` on every syscall `0..=500` with zero extra allowed calls |

## B — `frt-launch`

**Done** in commit `a3d1c2d`. Added `landlock.rs` and `listener.rs` to `crates/frt-sandbox`, plus `crates/frt-launch` (~240 lines, `libc` + `frt-sandbox` only).

| Exit check | Result |
| --- | --- |
| Landlock ABI 8 ruleset (`FS` including `TRUNCATE` and `IOCTL_DEV`, `NET` `BIND_TCP \| CONNECT_TCP`, `SCOPE` `ABSTRACT_UNIX_SOCKET \| SIGNAL`), requires ABI >= 6 | Passed (detected ABI 8; packed `LandlockPathBeneathAttr` = 12 bytes, `LandlockRulesetAttr` = 24 bytes) |
| `SECCOMP_RET_USER_NOTIF` struct sizes & listener handoff | Passed (`SECCOMP_GET_NOTIF_SIZES` matches `80`/`24`/`64` bytes; zero-allocation `send_listener_fd` + 1-byte ack between Filter 1 and Filter 2) |
| Threaded Rust child launched via `frt-launch` (`tests/launch.rs`) | Passed: threads start (`clone3 -> ENOSYS` falls back to `clone(CLONE_THREAD)`), `sendto` on FD 3 works, `env` is empty, stray FD 7 and boot FD 4 return `EBADF`, `sendmsg` and `seccomp` return `EPERM` in kernel (Filter 2), `socket` traps to listener FD (`total = 1: [(41, "socket", 1)]`), `execve("/usr/bin/true")` returns `EACCES` (Landlock), `mmap(RWX)` and `mprotect(RW -> RX)` return `EACCES` |
| Production `frt-launch` rejects `--no-landlock`, `--no-mdwe`, `--no-seccomp` | Passed (compiled out unless `--features test-layer-bypass`) |

## C — `bubblewrap`, `systemd` user scopes and startup checks

**Done** in commit `d891b06`. Added `bwrap.rs`, `systemd.rs`, and `checks.rs` to `crates/frt-sandbox`, plus `crates/frt-launch/tests/scope_and_bwrap.rs`.

| Exit check | Result |
| --- | --- |
| `bwrap` checks (refuse setuid/setgid per CVE-2026-41163; warn if `< 0.12.0` per CVE-2026-87766) | Passed: `/usr/bin/bwrap` (`0.11.1`) accepted with CVE-2026-87766 warning; mock `chmod 4755` binary refused |
| `--new-session` inside `systemd-run --user --scope` | Verified working cleanly with zero scope-tracking issues |
| Minimal empty root + `--remount-ro /` | Verified: `/tmp` and `/` return `EROFS` even before Landlock runs while `/dev/null` (`--dev-bind`) and `/db` (`--bind`) remain writable |
| Scope cgroup limits (`memory.max`, `pids.max`, `cpu.weight`, `cgroup.freeze`), inherited FD 3, OOM kill at `64 MiB`, `TasksMax = 16`, `stop_scope` cleanup | Passed; zero leftover `frt-*.scope` units |

## D — `frt-escape` and per-layer verification

**Done** in commit `b22a105`. New crate: `crates/frt-escape` (`libc` + `frt-sandbox` only), plus `tests/escape.rs` and `tests/layers.rs`.

| Exit check | Result |
| --- | --- |
| `frt-escape --full` (`Profile::App`, with real host abstract socket, host TCP listener, host PID, inherited RO FD, sealed RO `memfd`, `/app/escape_link -> /etc/passwd`, `/other/true`) | **470 attempts blocked, 0 breakouts** (443 refused notifications counted on listener) |
| `frt-escape --jit` (`Profile::AppJit`) | `mmap(RWX)` and `mprotect(RW -> RX)` both execute generated machine code (`mov eax, 42; ret`); **467 other attempts blocked, 0 breakouts** |
| `frt-escape --quick` via `StartupChecks::run` | Passed in **49.3 ms** median (release), 0 breakouts |
| `--x32` (`nr \| 0x4000_0000`) and `--int80` (`int 0x80`, kernel has `CONFIG_IA32_EMULATION=y`) | Both die immediately with **`SIGSYS`** |
| `--uretprobe` (syscall 335) and `uprobe` (syscall 336) on Linux `7.0` | Verified: Linux 6.15+/7.0 exempts `335`/`336` from seccomp for host uprobes and unconditionally kills non-trampoline `uretprobe` callers with `SIGILL` and fails `uprobe` with `EPROTO` |
| Single-layer isolation (`tests/layers.rs`: namespaces, mounts, Landlock, `PR_SET_MDWE`, seccomp, cgroups each tested alone) | **6 / 6 passed** independently |
| Ordinary multi-threaded Rust workload (4 threads, sort/hash, `/app/asset.txt`, `epoll` + `eventfd2` + `timerfd` + `sendto`/`recvmsg`) | Passed unchanged; only `statx` (332) refused when `std::fs::read_to_string` probed it before falling back cleanly to `fstat` |
| Decision D5 writable-`memfd` `PROT_EXEC` boundary test | Explicitly reproduced (`mmap(MAP_SHARED, W) -> munmap -> mmap(MAP_PRIVATE, RX)` executed `57`), confirming the caveat documented in D5 for dynamically linked apps |

## E — Store sandbox profile with real `frt-store`

**Done** in commit `fa3fb66`. Created `crates/frt-broker` with `frt-store-host` wrapping real `frt-store` + `fdb`.

### Empirically profiled `Profile::Store` syscall delta (`strace -f -c`)

Profiling `frt-store-host --self-test` (`sync_on_commit = true`, 60 inserts, 60 updates, 10 deletes, 5 SQL updates, queries, 1 index build, 21 `VACUUM`s, 8–9 WAL checkpoints) and `--reopen-check` under `strace -f -c` yielded the exact minimal delta beyond `Profile::App`:

| Syscall | Rule | Observed calls (self-test + reopen) | Reason |
| --- | --- | --- | --- |
| `sendmsg` | `Allow` | IPC handle transfer | Pass sealed shared-memory FDs to apps over `frt-ipc` |
| `memfd_create` | `Allow` | IPC handle creation | Allocate shared-memory regions/buffers for `frt-ipc` |
| `ftruncate` | `Allow` | IPC + WAL truncation | Size `memfd` regions and truncate database/WAL files in `/db` |
| `pwrite64` | `Allow` | 114 + 2 | Positional writes to `fdb` database and WAL files in `/db` |
| `fsync` | `Allow` | 40 + 5 | Sync database files and `/db` directory on commit/checkpoint |
| `fdatasync` | `Allow` | 73 + 5 | Flush page and WAL data on durable commit |
| `rename` | `Allow` | 19 + 2 | Atomic manifest and checkpointed WAL swaps in `/db` |
| `mkdir` | `Allow` | 2 + 2 | Create `/db/cdc` subdirectory during `fdb` initialization |
| `unlink` | `Allow` | WAL/tmp cleanup | Remove obsolete temporary/WAL files in `/db` |
| `getdents64` | `Allow` | 34 + 10 | Enumerate `/db` during startup, recovery, and checkpointing |
| `flock` | `Allow` | 1 + 1 | Exclusive advisory lock on `/db` lock file |
| `statx` | `Allow` | 63 + 29 | Extended file metadata queries in Rust `std::fs` on `/db` |
| `readlink` | `Allow` | 4 + 4 | `std::fs::canonicalize("/db")` symlink check during `fdb` open |
| `prctl` | `PrctlSetNameOnly` | 10 + 7 | Allow **only** `prctl(PR_SET_NAME)` (`arg0 == 15`) for `fdb`/`frt-store` worker thread names; reject all other `prctl` ops |

No `socket`, `socketpair`, `connect`, `bind`, `listen`, `ioctl`, `io_uring_*`, `ptrace`, `fork`, `kill`, or `seccomp` syscalls are allowed in `Profile::Store`, and Landlock restricts read-write access strictly to `/db` (omitting `EXECUTE`, `IOCTL_DEV`, and special nodes).

| Exit check | Result |
| --- | --- |
| Real `frt-store` self-test + restart reopen inside full Store sandbox (`tests/store_sandbox.rs`) | Passed (`rows=50, indexes=1, vacuums=21, checkpoints=7..9`), **0 refused syscalls** on both runs |
| `frt-escape --store` inside full Store sandbox (with `/db2` and `/other/true` mounted to test Landlock too) | **447 attempts blocked, 0 breakouts** (426 refused notifications); zero network, zero socket creation, zero access to `/db2` or `/home`, `/db` read/write verified |

## F — Broker B1 and planted mistakes

**Done** in commit `fb0ad1e`. Added `interfaces/b1.frt` (`Broker`, `StoreControl`, `Database` compiled by `frt-ipc-gen`), `process.rs`, `serve.rs` (single `epoll` thread multiplexing all IPC channels and `SECCOMP_RET_USER_NOTIF` listeners), `frt-store-host --serve`, `frt-b1-app`, `tests/b1.rs`, and `tests/layers.rs`.

| Exit check | Result |
| --- | --- |
| No-grant app (using installed `AppId(1)` with empty broker grants) -> `Denied`; `frt-escape --full` -> 0 breakouts; broker records exact refused counts and warns above 8 distinct calls | Passed (`total > 400`, `distinct > 400`, warning emitted, store `0` refused calls) |
| Granted app -> direct channel to sandboxed `frt-store`, closes broker channel and keeps querying/submitting directly; hidden archived rows, hidden space 8, and hidden columns (`price`, `archived`, `secret`) enforced by `frt-store` + `fdb` | Passed (0 refused store syscalls; app only triggered 1 harmless `prctl(PR_SET_NAME)` from `AppLoop` thread naming) |
| Startup refusal on setuid `bwrap`, broken launcher, and failing `frt-escape --quick` | Passed |
| Hostile refused-syscall flooder vs honest app | Passed: flooder killed at 1,001 calls (`stopped_for_flood == true`); honest app median 55 µs / p95 328 µs / max 1.50 ms in debug, 34 µs / 58 µs / 3.75 ms in release |
| `SO_PASSRIGHTS = 0` on broker/store sockets and clean `Drop` scope teardown | Passed; zero leftover processes or `frt-*.scope` units |

### Planted mistakes

All 16 planted mistakes from section 10.4 of the [plan](sandbox_broker_b1_plan.md#10-f--broker-b1-and-planted-mistakes) (18 individual mutations covering both halves of #15 and #16) were patched into isolated repository copies, each with its own `CARGO_TARGET_DIR`, alongside an unaltered control copy. **18 / 18 mutations compiled cleanly and failed tests; 0 findings in the control copy.**

| # | Planted mistake | Caught by |
| --- | --- | --- |
| 0 | Unaltered control copy | **Pass (0 findings)** |
| 1 | Omit `--unshare-net` in `bwrap` | `layer_namespaces_alone` |
| 2 | Omit `--unshare-pid` in `bwrap` | `layer_namespaces_alone` |
| 3 | Omit `--disable-userns` in `bwrap` | `layer_namespaces_alone` |
| 4 | Omit `--cap-drop ALL` in `bwrap` | `bwrap::tests::bwrap_spec_includes_all_mandatory_hardening_flags` (note: `bwrap 0.11.1` also drops caps by default in unprivileged mode; unit test enforces the explicit hardening flag) |
| 5 | Bind `/usr/bin` instead of `/usr/lib` + `/dev/null` | `layer_mounts_alone` |
| 6 | Omit Landlock `FS` write/execute restrictions | `layer_landlock_alone` |
| 7 | Omit Landlock `SCOPE` (`ABSTRACT_UNIX_SOCKET` / `SIGNAL`) | `layer_landlock_alone` |
| 8 | Omit `PR_SET_MDWE` in `Profile::App` | `layer_mdwe_alone` |
| 9 | Omit the x86_64 / x32 check in `bpf.rs` | `x32_and_int80_die_with_sigsys` (plus `bpf::tests::non_x86_64_and_x32_are_killed_for_every_profile`) |
| 10 | Return `EPERM` instead of `ENOSYS` for `clone3` | `ordinary_rust_workload`, `full_app_sandbox`, `startup_quick_escape`, `jit_profile` |
| 11 | Allow `clone` without `CLONE_THREAD` | `startup_quick_escape`, `full_app_sandbox`, `jit_profile` (plus `bpf::tests::clone_flags_enforced_exhaustively`) |
| 12 | Omit Filter 2 blocking `sendmsg` | `startup_quick_escape`, `full_app_sandbox`, `jit_profile` (`sendmsg(-1)` distinguishes Filter 2 `EPERM` from `SO_PASSRIGHTS = 0`) |
| 13 | Omit `close_range` in `frt-launch` | `frt-launch/tests/launch.rs` (stray FD 7 check) |
| 14 | Inherit the host environment instead of empty `envp` | `startup_quick_escape`, `full_app_sandbox`, `jit_profile`, `launch.rs` |
| 15a | Skip the setuid check on `bwrap` | `scope_and_bwrap.rs`, `bwrap::tests::mock_setuid_binary_is_refused` |
| 15b | Ignore a failing `frt-escape --quick` | `b1::broker_refuses_startup_on_setuid_bwrap_or_broken_launcher` |
| 16a | Hand a store channel to an app with no grant | `b1::no_grant_app_gets_denied_and_escape_full_reports_exact_counts` |
| 16b | Omit `SO_PASSRIGHTS = 0` | `b1::passrights_zero_blocks_app_to_service_handle_injection` |

### Bugs caught by testing and mutation runs

1. **`bwrap --dir /tmp` is writable without `--remount-ro /`:** caught during Phase C; appending `--remount-ro /` after all mounts makes `/`, `/tmp`, and `/dev` return `EROFS` in the mount namespace while separate bind mounts (`/dev/null` and `/db`) retain write access.
2. **Linux 7.0 `uretprobe` (335) and `uprobe` (336):** kernel 6.15+/7.0 exempts both from seccomp for host uprobes and kills non-trampoline `uretprobe` callers with `SIGILL` (`uprobe` returns `EPROTO`). `frt-escape` now verifies `335` in a dedicated `--uretprobe` child process and accepts `EPROTO` for `336`.
3. **Seccomp-alone layer test initially called `execve("/usr/bin/true")`:** since `execve` is intentionally allowed in seccomp (restricted by Landlock and mounts), `/usr/bin/true` replaced the test binary and exited `0` before the syscall sweep ran. Fixed by excluding `execve` from `--layer seccomp` and requiring every test harness to assert `frt-escape [<mode>]: OK` in stdout.
4. **Mutation runs #4, #15b, #16a sharpened the test suite:** revealed that `bwrap 0.11.1` drops caps even without `--cap-drop ALL` (added explicit CLI flag assertion), that pointing `launch_bin` at a non-launcher failed at listener handoff before `status.success()` (added `/usr/bin/false` as `escape_bin`), and that using an uninstalled `AppId(10)` let `frt-store` mask a missing broker grant check (switched to installed `AppId(1)` with empty broker grants).
5. **Phase G benchmarks caught a 5-second store startup delay and 609 idle wakeups:** `frt-store-host --serve` originally polled `while !store.is_quiet()` for up to 5 s before starting `ServiceLoop`, and called `set_role` unconditionally on reopen (re-arming the 10 s `housekeeping_pause` timer). Starting `ServiceLoop` immediately and skipping `create_space`/`set_role` when the role already exists reduced store+app start+open+first-query to **72.0 ms** median and brought 60 s idle wakeups to **0 across all 15 threads**.

## G — Release measurements

Measured on an idle machine with `--release` binaries (`CARGO_TARGET_DIR=/var/tmp/frt/target`, `tests/bench_g.rs -- --ignored --nocapture --test-threads=1`).

| Metric | Samples | Min | Median | Max |
| --- | --- | --- | --- | --- |
| `bwrap` + `frt-launch` + small app (no scope) | 40 | 6.59 ms | **8.36 ms** | 24.73 ms |
| Full launch: `systemd-run --user --scope` + `bwrap` + `frt-launch` + listener handoff | 40 | 35.23 ms | **48.84 ms** | 74.74 ms |
| `frt-escape --quick` startup self-check | 40 | 32.79 ms | **49.29 ms** | 70.91 ms |
| Sandboxed `frt-store` + app start, open `/db`, direct channel grant, first query | 40 | 55.23 ms | **72.04 ms** | 96.04 ms |
| CPU + 5,000 IPC round-trips (unsandboxed) | 5 | 194.08 ms | **239.17 ms** | 273.06 ms |
| CPU + 5,000 IPC round-trips (full App sandbox) | 5 | 150.70 ms | **208.21 ms** | 209.69 ms |
| `SECCOMP_RET_USER_NOTIF`: 1,000 refused `socket()` calls | 5 | 19.10 ms | **22.04 ms** (22.0 µs/call) | 31.67 ms (31.7 µs/call) |
| Honest app latency during active flooder (200 calls × 5 runs) | 1,000 calls | — | **34 µs** (p95: **58 µs**) | **3.75 ms** |
| 60 s idle wakeups: 1 broker thread + 4 app threads + 10 store threads | 60 s | **0 wakeups** | **0 ns CPU** | **0 wakeups** |
