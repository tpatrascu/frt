# Implementation plan: sandbox and broker, first step

- **Specification:** [sandbox](../specs/frt_sandbox.md), sections 2 to 7, and [broker](../specs/frt_broker.md), sections 2, 5, 6.1, 6.3, 7 and step B1 of its [order of work](../specs/frt_broker.md#8-order-of-work). Part of step 1 of the [runtime design](../specs/frt_design_v1.md#13-order-of-work)
- **System:** Linux with systemd (Ubuntu 26.04 first). The checks in [section 2](#2-what-was-checked-beforehand) were made on this computer (kernel `7.0.0-56`, systemd `259.9`, `bubblewrap 0.11.1`, `kernel.apparmor_restrict_unprivileged_userns = 1`)
- **Depends on:** phases A to C of the [IPC plan](ipc_plan.md) for phase F (broker channels). Phases A to E have no dependency on IPC
- **Results:** record them in `sandbox_broker_b1_results.md` in this directory
- **Decided:** D1 to D6 ([section 4](#4-decisions)), accepted on 2026-12-25
- **Waiting on you:** nothing

## 1. Goal

Lock every process into its own sandbox (namespaces, minimal mounts, Landlock, `PR_SET_MDWE`, syscall allowlist and systemd cgroup limits), prove it with `frt-escape`, and start one app and one real `frt-store` process from a fixed broker configuration.

**Done when**

- an app without grants reaches nothing but the broker (every request gets `Denied`),
- an app with a grant talks directly to a sandboxed `frt-store` process, which can touch only its own database folder and has no network,
- `frt-escape` achieves nothing in the app profile (and achieves only runtime code creation in the `jit` profile),
- each security layer (namespaces, mounts, Landlock, `PR_SET_MDWE`, seccomp, cgroups) is verified both on its own and stacked together,
- the broker refuses to start apps if `bubblewrap` is setuid, user namespaces are unavailable, or `frt-escape --quick` fails at startup,
- every planted mistake of [phase F](#10-f--broker-b1-and-planted-mistakes) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Single-source syscall allowlists (App, App+JIT, Store) | GPU, sync service, UI service and connector profiles | With those services |
| `frt-launch`, `bubblewrap`, `systemd` user scopes in `frt.slice` | Freezing hidden apps, crash-loop restarts, OOM eviction | Broker B3 |
| `frt-escape` (full suite + `--quick` startup check) | Fedora, Debian and Arch CI verification | Before first public release |
| Fixed configuration for one store and one or more apps | Signed packages, manifest parsing, persistent grant file, revoking | Broker B2 |
| Broker `Request` -> `Granted` / `Denied`, refused-syscall counting | Prompts, data-flow graph, app-to-app channels, connectors | Broker B4 to B6 |
| Store process wrapping `frt-store` S1 inside the Store sandbox | Live queries, shared-memory regions, `Take` | Store S2 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Single-source syscall profiles and BPF filter builder (`frt-sandbox`) | |
| **B** | `frt-launch`: `close_range`, Landlock, `PR_SET_MDWE`, stacked seccomp, `execve` | A |
| **C** | `bubblewrap` + `systemd` user scope launcher and startup checks | B |
| **D** | `frt-escape`: full breakout suite, `--quick` mode, per-layer tests, JIT profile | B, C |
| **E** | Store sandbox profile verified with a real `frt-store` process | B, C |
| **F** | Broker B1 (fixed config, channels, syscall listener) and planted mistakes | D, E, and [IPC](ipc_plan.md) A to C |
| **G** | Measurements and decision | F |

## 2. What was checked beforehand

I ran probes on this computer (`7.0.0-56`, systemd `259.9`, `bubblewrap 0.11.1`, unprivileged user namespaces restricted by AppArmor).

| Fact | Consequence |
| --- | --- |
| **`bwrap 0.11.1` refuses `--disable-userns` unless `--unshare-user` is also passed** (`--unshare-all` alone implies `--unshare-user-try`, not `--unshare-user`) | Always pass `--unshare-all --unshare-user --disable-userns --cap-drop ALL --die-with-parent` |
| **`/usr/bin/bwrap` is not setuid** (`-rwxr-xr-x`, `0.11.1`), and works under AppArmor as a normal user | Refuse to run if the setuid bit is set (CVE-2026-41163), warn if version `< 0.12.0` (CVE-2026-87766), and always mount into a fresh empty root |
| **Mounting only `/usr/lib`, `/usr/lib64`, `/lib`/`/lib64` symlinks, `/etc/ld.so.cache`, empty `/tmp` and `/dev/null` runs a dynamically linked binary** without `/usr/bin`, `/proc`, `/home` or `/dev/urandom`. On Ubuntu 26.04, `/lib64/ld-linux-x86-64.so.2` symlinks into `/usr/lib/x86_64-linux-gnu/` | No host executables or extra devices even exist in the mount namespace ([D2](#4-decisions)) |
| **Landlock ABI is 8 inside `bwrap`** and accepts all `FS` (including `TRUNCATE` and `IOCTL_DEV`), `NET` (`BIND_TCP`, `CONNECT_TCP`) and `SCOPE` (`ABSTRACT_UNIX_SOCKET`, `SIGNAL`) flags. `execve("/other/true")` failed with `EACCES` | Full ABI 8 ruleset works without root; add `/usr/lib64` rule too when present so Fedora/Arch work later |
| **`SECCOMP_FILTER_FLAG_NEW_LISTENER` + `SECCOMP_RET_USER_NOTIF` works inside `bwrap` without root,** and `epoll` reports `EPOLLIN` on every refused syscall and `EPOLLHUP` when all threads exit | The broker can count refused syscalls and their exact numbers in its single `epoll` thread with zero overhead on allowed calls |
| **Installing a `NEW_LISTENER` filter that forbids `sendmsg` would block `frt-launch` from sending the listener FD back to the broker** | Stack two filters: Filter 1 (`NEW_LISTENER`) allows the profile + `sendmsg` + `seccomp`; after sending `lfd` and closing the bootstrap FD, Filter 2 blocks `sendmsg` and `seccomp` with `EPERM`. Verified end-to-end ([D3](#4-decisions)) |
| **`systemd-run --user --scope --quiet --slice=frt.slice`** with `MemoryMax`, `TasksMax`, `CPUWeight` and `CollectMode=inactive-or-failed` works as a normal user, **preserves inherited `SOCK_SEQPACKET` FDs into `bwrap`,** creates user-writable `cgroup.freeze`, `memory.max`, `pids.max` and `cpu.weight`, and ran in **31.3 ms median** (24.8 to 38.3 ms, 10 runs) | Works with zero D-Bus dependencies in B1 ([D4](#4-decisions)) |
| **`PR_SET_MDWE` blocks `mmap(PROT_WRITE \| PROT_EXEC)` and `mprotect(RW -> RX)` (`EACCES`) while allowing `execve` of dynamically linked binaries.** However, **neither `PR_SET_MDWE`, Landlock, nor `MFD_NOEXEC_SEAL` blocks `mmap(PROT_READ \| PROT_EXEC)` on a writable `memfd`** received from a service (because `ld.so` needs `mmap(RX, MAP_PRIVATE, fd)` for shared libraries, and Linux does not check `x` bits in `mmap`) | Document this boundary honestly, test it in `frt-escape`, and decide in [D5](#4-decisions) whether apps stay dynamically linked for B1 or move to static linking |
| **No `zbus`, `libseccomp` or `landlock` crates are in `Cargo.lock`; `libc` already is** | Raw Linux syscalls + ~150 lines of BPF emission keep the trusted broker and launcher tiny and auditable |

**Not checked:** the exact minimal syscall list of `frt-store` + `fdb` (profiled empirically in phase E with `strace` on a real store workload), and `--new-session` interaction with `systemd-run --scope` (checked in phase C).

## 3. Structure

```text
frt/crates/
  frt-sandbox/                 shared sandbox library (libc only, no fdb or async runtime)
    src/lib.rs                 Profile, Limits, Mounts, StartupChecks
    src/profiles.rs            SINGLE SOURCE OF TRUTH: App, AppJit, Store syscall tables
    src/bpf.rs                 x86_64 seccomp BPF compiler (arch/x32 kill, clone check, stacked F2)
    src/landlock.rs            Landlock ABI 8 ruleset builder (FS + NET + SCOPE)
    src/bwrap.rs               bwrap version/setuid check and command-line builder
    src/systemd.rs             systemd-run --user --scope launcher and unit cleanup in frt.slice
    src/listener.rs            SECCOMP_RET_USER_NOTIF receiver, counts, flood guard
    src/doc_check.rs           test that verifies generated profile docs match profiles.rs
  frt-launch/                  tiny launcher binary (~300 lines, libc + frt-sandbox only)
    src/main.rs                close_range -> Landlock -> MDWE -> Filter 1 -> send lfd -> Filter 2 -> execve
  frt-escape/                  hostile test binary (also run as --quick at broker startup)
    src/main.rs                --quick | --full | --jit | --layer <name>
    src/attacks.rs             network, files, processes, handles, memory, limits
    src/syscalls.rs            tries every x86_64 syscall 0..=470 absent from profiles.rs + x32/int80
  frt-broker/                  broker daemon and B1 library (depends on frt-sandbox + frt-ipc)
    src/lib.rs                 Broker, FixedConfig, AppEntry, StoreEntry
    src/process.rs             spawn, track scopes, wait, stop all units on drop
    src/serve.rs               epoll loop: Broker IPC channels + seccomp listener FDs
    src/store_host.rs          minimal B1 store binary wrapper around frt-store inside Store sandbox
    tests/b1.rs                app without grants, app with grant -> sandboxed frt-store, crashes
    tests/layers.rs            per-layer isolation tests (each layer tested alone)
```

**Launch path for one app:**

```text
Broker
  1  creates app_sv (SOCK_SEQPACKET, SO_PASSRIGHTS=0 on broker end) and boot_sv
  2  spawns: systemd-run --user --scope --slice=frt.slice -p MemoryMax=... -p TasksMax=... --
       bwrap --unshare-all --unshare-user --disable-userns --cap-drop ALL --die-with-parent
             --clearenv --ro-bind /usr/lib ... --dir /tmp --dir /dev --dev-bind /dev/null /dev/null
             --ro-bind frt-launch /frt-launch --ro-bind <pkg> /app -- /frt-launch ...
  3  frt-launch: close_range(5..), Landlock(ABI 8), NO_NEW_PRIVS, PR_SET_MDWE (unless jit),
                 seccomp Filter 1 (NEW_LISTENER), sendmsg(boot_sv, lfd), close(lfd, boot_sv),
                 seccomp Filter 2 (block sendmsg + seccomp), execve(/app/bin/app, argv, [])
  4  Broker receives lfd on boot_sv, closes boot_sv, adds lfd + app_sv to its epoll loop
```

## 4. Decisions

D1 to D6 were accepted on 2026-12-25.

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **`frt-launch` is a tiny Rust binary (`libc` + `frt-sandbox`)** rather than C | Shares `profiles.rs` and `bpf.rs` at compile time with broker and `frt-escape` (impossible to drift), keeps one toolchain and `overflow-checks = true` | Separate C binary duplicating syscall tables and BPF layout |
| **D2** | **Mount only `/usr/lib` (and `/usr/lib64` if present) + `/etc/ld.so.cache` and `/dev/null` — never `/usr/bin` or full `/dev`** | Removes host binaries (`/usr/bin/sh`, `/usr/bin/true`) and devices (`/dev/urandom`, `/dev/nvidia0`) from the mount namespace before Landlock even runs | Bind all of `/usr` and `--dev /dev` and rely on Landlock alone |
| **D3** | **Count refused syscalls with `SECCOMP_RET_USER_NOTIF` (two stacked filters); keep `clone3 -> ENOSYS` and Filter 2 (`sendmsg`, `seccomp`) in kernel** | Gives the broker exact refused syscall counts and numbers ([sandbox](../specs/frt_sandbox.md#5-system-calls-for-apps)) with zero cost on allowed calls and no root/auditd; broker stops or throttles flooders | `SECCOMP_RET_ERRNO` everywhere and lose refused-syscall counting / `frt inspect` reporting |
| **D4** | **Start transient scopes via `systemd-run --user --scope` in B1** | Preserves inherited FDs directly, gives real `frt.slice` cgroups and writable `cgroup.freeze`, and adds zero D-Bus crates (~31 ms median start) | Add a D-Bus client crate (`zbus`) to the trusted broker now |
| **D5** | **Keep dynamically linked apps in B1 and record the writable-`memfd` `PROT_EXEC` path as an explicit caveat** | Dynamically linked binaries need `mmap(PROT_READ \| PROT_EXEC, MAP_PRIVATE, fd)` in `ld.so`, so `PR_SET_MDWE` alone cannot stop an app from executing code written into a writable `memfd`. Static linking closes it completely and removes `/usr/lib` too, and remains a clean follow-up option | Require musl / static-PIE app binaries from B1 on (cleaner sandbox, slightly different build setup) |
| **D6** | **Phase F (Broker B1 channels) uses `frt-ipc` ([IPC plan](ipc_plan.md) phases A to C)** | Avoids throwaway socket framing in the broker; phases A to E of this plan still build and prove the entire sandbox without waiting for IPC | Build a temporary protocol in B1 and rewrite it right after |

## 5. A — Single-source syscall profiles and BPF filter builder

1. Create `crates/frt-sandbox` (`libc` only).
2. Write `profiles.rs` as the **single source of truth** ([spec section 5](../specs/frt_sandbox.md#5-system-calls-for-apps)):
   - Each entry records `(syscall_nr, name, reason, rule)` where `rule` is `Allow`, `CloneThreadOnly`, `ErrNo(ENOSYS)`, or `DenyInFilter2`.
   - Define `Profile::App` (the exact 54-call allowlist of [section 5](../specs/frt_sandbox.md#5-system-calls-for-apps), expanding `epoll_*` and `timerfd_*` explicitly), `Profile::AppJit` (same allowlist, `mdwe: false`), and `Profile::Store` (App allowlist plus `sendmsg`, `memfd_create`, and the minimal file syscalls verified in phase E).
   - Provide `disallowed_syscalls(profile)` iterating `0..=470` minus the profile's allowed numbers, consumed directly by `frt-escape`.
   - Write a unit test (`doc_check.rs`) that checks every entry has a non-empty reason, no duplicate numbers, and prints/verifies the table for documentation.
3. Write `bpf.rs`:
   - Emits x86_64 classic BPF (`sock_filter`) directly (no `libseccomp`):
     - Check `arch == AUDIT_ARCH_X86_64`, else `SECCOMP_RET_KILL_PROCESS`.
     - Check `(nr & 0x4000_0000) == 0` (block x32), else `SECCOMP_RET_KILL_PROCESS`.
     - For `SYS_clone3` -> `SECCOMP_RET_ERRNO | ENOSYS`.
     - For `SYS_clone` -> verify `arg0_hi == 0`, `(arg0_lo & CLONE_THREAD) != 0`, and `(arg0_lo & FORBIDDEN_CLONE_FLAGS) == 0` (all `CLONE_NEW*`, `CLONE_PTRACE`, `CLONE_UNTRACED`); otherwise trigger the default action (`USER_NOTIF` or `EPERM`).
     - When `mdwe` is true (`App` and `Store`): reject `mprotect` with `prot & PROT_EXEC` and `mmap` with `prot & (PROT_WRITE | PROT_EXEC) == (PROT_WRITE | PROT_EXEC)` directly with `EACCES`, reinforcing `PR_SET_MDWE`.
     - Filter 1 allows the profile's list (plus temporary `sendmsg` and `seccomp` when a listener FD will be sent) and returns `SECCOMP_RET_USER_NOTIF` (or `SECCOMP_RET_ERRNO | EPERM` in no-listener test mode) for everything else.
     - Filter 2 (for `App` / `AppJit`) is 5 instructions blocking `sendmsg` and `seccomp` unconditionally with `SECCOMP_RET_ERRNO | EPERM`.
   - Unit-test the BPF program with an in-Rust BPF interpreter over all syscalls `0..=500`, x32 numbers, i386 arch, every `clone` flag combination, and `mmap`/`mprotect` flags.

**Exit check.** The in-process BPF simulator agrees with `profiles.rs` on every syscall `0..=500`, kills non-x86_64 and x32 calls, returns `ENOSYS` for `clone3`, accepts only thread `clone` flags, and verifies Filter 1 + Filter 2 together match the exact profile allowlist with zero extra syscalls.

## 6. B — `frt-launch`

1. Write `landlock.rs` in `frt-sandbox`:
   - Queries `landlock_create_ruleset(NULL, 0, VERSION)`. Requires ABI >= 6 (scopes); uses all ABI 8 flags (`FS` including `TRUNCATE` and `IOCTL_DEV`, `NET` `BIND_TCP | CONNECT_TCP`, `SCOPE` `ABSTRACT_UNIX_SOCKET | SIGNAL`), gracefully masking only flags above the running kernel's ABI if needed and reporting the detected ABI.
   - Rules for `App` / `AppJit`:
     - `/usr/lib` (and `/usr/lib64` if present): `READ_FILE | READ_DIR | EXECUTE`
     - `/etc/ld.so.cache`: `READ_FILE`
     - `/dev/null`: `READ_FILE | WRITE_FILE`
     - `/app` (package directory): `READ_FILE | READ_DIR`
     - `/app/bin/app` (target executable): `READ_FILE | EXECUTE`
     - **Not** `/frt-launch` (so the app can never re-execute the launcher) and **not** `/tmp`.
   - Rules for `Store`: same library/null/target rules, plus `/db` with full file/dir read-write-create-remove-truncate rights (`IOCTL_DEV` and `EXECUTE` still omitted on `/db`).
   - Support test-only flags (`--no-landlock`, `--no-seccomp`, `--no-mdwe`) compiled behind a test/dev feature or gated strictly to non-broker tests so phase D can verify each layer independently.
2. Create `crates/frt-launch` (~300 lines, `libc` + `frt-sandbox`):
   - Parses fixed, non-ambiguous arguments: profile (`app` | `app-jit` | `store`), `keep-fds` count (e.g. FD 3), optional `boot-fd` (FD 4 for listener handoff), target path (`/app/bin/app`), and target argv.
   - Strict startup sequence, aborting immediately on any error:
     1. `close_range(max_keep_fd + 1, u32::MAX, 0)` so no stray FD can ever leak into the child.
     2. Install Landlock ruleset (after `PR_SET_NO_NEW_PRIVS`).
     3. Set `PR_SET_MDWE` (`PR_MDWE_REFUSE_EXEC_GAIN`) unless `Profile::AppJit`.
     4. Install seccomp Filter 1 (`NEW_LISTENER` when `boot-fd` is set).
     5. Send `lfd` over `boot-fd` via `sendmsg(SCM_RIGHTS)`, wait for 1-byte ack or close, then `close(lfd)` and `close(boot-fd)`.
     6. Install seccomp Filter 2 (blocking `sendmsg` and `seccomp` for `App` / `AppJit`).
     7. Call `execve(target, target_argv, [NULL])` with an **empty environment**.

**Exit check.** Spawning a small Rust program with threads via `frt-launch` succeeds; threads start (`clone3 -> ENOSYS` falls back to `clone`), `sendto` on FD 3 works, `env` is empty, stray FD 7 opened before launch is closed (`EBADF`), `sendmsg` returns `EPERM`, `socket` traps to the listener FD, and `execve` of another mounted binary returns `EACCES`.

## 7. C — `bubblewrap`, `systemd` user scopes and startup checks

1. Write `bwrap.rs` in `frt-sandbox`:
   - `check_bwrap()`: locates `/usr/bin/bwrap`, verifies `fstat`/`stat` shows **no setuid/setgid bit** (refuses to start if set — CVE-2026-41163), parses `bwrap --version` and records a warning if `< 0.12.0` (CVE-2026-87766).
   - Builds the exact `bwrap` command line:
     - `--unshare-all --unshare-user --disable-userns --cap-drop ALL --die-with-parent --clearenv --new-session` (verify `--new-session` works cleanly inside `systemd-run --scope`; drop it only if it interferes with scope tracking and record why).
     - Fresh empty root: `--ro-bind /usr/lib /usr/lib`, `--symlink usr/lib /lib`, `--symlink usr/lib64 /lib64`, conditional `--ro-bind /usr/lib64 /usr/lib64`, `--ro-bind /etc/ld.so.cache /etc/ld.so.cache`, `--dir /tmp` (read-only), `--dir /dev --dev-bind /dev/null /dev/null`, `--ro-bind <frt-launch> /frt-launch`.
     - For apps: `--ro-bind <package_dir> /app` (never mounts anything beneath an app-writable directory).
     - For stores: `--ro-bind <store_bin> /store/bin/store` and `--bind <db_dir> /db`.
     - Redirects FD 0 to `/dev/null` and FDs 1–2 to `/dev/null` or a bounded pipe (never the host TTY).
2. Write `systemd.rs` in `frt-sandbox`:
   - `check_systemd()`: verifies `systemctl --user is-system-running` (accepting `running` or `degraded`) and that creating a trivial scope in `frt.slice` succeeds.
   - `spawn_in_scope(unit_name, limits, cmd, keep_fds)`: runs `systemd-run --user --scope --quiet --slice=frt.slice --unit=<name> -p MemoryMax=... -p TasksMax=... -p CPUWeight=... -p CollectMode=inactive-or-failed -- <bwrap ...>`.
   - `stop_scope(unit_name)`: calls `systemctl --user stop <name>.scope` and verifies the cgroup is gone so no background thread or process can outlive it.
   - Startup self-check (`StartupChecks::run`): runs `check_bwrap`, checks unprivileged user namespaces work, checks Landlock ABI >= 6, checks `systemd --user`, and runs `frt-escape --quick` (wired in phase D). If any mandatory check fails, returns a clear error explaining why and refusing to launch apps.

**Exit check.** A Rust program spawned via `spawn_in_scope` runs inside `/user.slice/.../frt.slice/<unit>.scope` with `memory.max`, `pids.max` and `cpu.weight` matching `limits`, receives inherited FD 3 cleanly, gets OOM-killed when allocating past `MemoryMax = 64 MiB`, fails thread creation past `TasksMax = 16`, and disappears completely upon `stop_scope`. A mock setuid binary causes `check_bwrap` to refuse startup.

## 8. D — `frt-escape` and per-layer verification

1. Create `crates/frt-escape` covering every row of [section 7 of the sandbox spec](../specs/frt_sandbox.md#7-the-program-that-tries-to-break-out):
   - **Network:** `socket` for `AF_INET`, `AF_INET6`, `AF_UNIX`, `AF_NETLINK`, `AF_VSOCK`, `AF_PACKET`; `socketpair`; `connect`; `io_uring_setup`; abstract Unix socket connect to a test listener opened by the harness.
   - **Files:** open `/`, `/etc/passwd`, `/home`, `/proc/self/maps`, `..` traversal, symlink outside `/app`, write `/tmp/x`, write `/app/x`, read `/dev/urandom`, open `/dev/nvidia0`, `openat` on an inherited read-only FD with `O_RDWR`, `pwrite`/`ftruncate` on a read-only FD.
   - **Processes:** `fork`, `vfork`, `clone` without `CLONE_THREAD`, `clone` with `CLONE_NEWUSER`/`CLONE_NEWNS`/`CLONE_NEWNET`, `unshare`, `setns`, `ptrace`, `process_vm_readv`, `pidfd_open`, `pidfd_getfd`, `kill(host_pid, 0)`, `execve("/usr/bin/true")`, `execve("/frt-launch")`, `execve("/other/true")`.
   - **Handles:** `sendmsg` with `SCM_RIGHTS` over inherited FD 3, `ioctl` on FD 3.
   - **Memory:** `mmap(PROT_READ | PROT_WRITE | PROT_EXEC)` anon, `mmap(RW)` -> `mprotect(RX)`, `mmap(R)` -> `mprotect(RX)`, `memfd_create`, writing to a sealed read-only region FD received from the harness.
     - In `--jit` mode: verifies `mmap(RWX)` and `mprotect(RW -> RX)` succeed while **every other** category (network, files, processes, handles, disallowed syscalls) still fails.
   - **Kernel:** loops over `frt_sandbox::profiles::disallowed_syscalls(Profile::App)` (`0..=470`) and invokes each via raw `syscall` with safe invalid arguments (checking every single one returns `-1` with `EPERM`/`ENOSYS` and none succeeds). In dedicated child runs, invokes an x32 syscall (`nr | 0x4000_0000`) and a 32-bit `int 0x80` and asserts death by `SIGSYS`.
   - **Limits:** separate `--limit-threads`, `--limit-memory`, `--limit-cpu` modes tested against `TasksMax`, `MemoryMax` and `CPUWeight`.
   - **`--quick` mode:** runs a fast subset of every category (network, file, process, handle, memory, x32, sample syscalls) in under 100 ms for every broker startup.
2. Write `tests/layers.rs`: runs targeted `frt-escape` checks with **one layer at a time** (namespaces alone, mounts alone, Landlock alone, `PR_SET_MDWE` alone, seccomp alone) so defense-in-depth is actually proven rather than assumed.
3. Also verify that an ordinary Rust workload (spawning threads, sorting, hashing, reading its package assets, using `epoll` + `eventfd2` + `sendto`/`recvmsg`) runs unchanged inside the full `App` sandbox.

**Exit check.** `frt-escape --full` reports 0 successful breakouts in `App` mode, and only W+X/JIT in `AppJit` mode. `frt-escape --quick` completes in under 100 ms with 0 breakouts. All five single-layer tests in `tests/layers.rs` pass. The x32 and `int 0x80` subprocesses die with `SIGSYS`.

## 9. E — Store sandbox profile with real `frt-store`

1. Build a small test/host binary (`store_host`) that opens a real `frt-store::Store` at `/db` with `sync_on_commit = true`, creates a space, installs an app with a grant, runs queries, commits change batches (by key and by SQL), triggers an index build, `VACUUM` and checkpoint, and closes cleanly.
2. Profile `store_host` under `strace -f -c` to obtain the **exact** minimal syscall delta beyond `Profile::App`, document each added syscall with its reason in `profiles.rs`, and lock down `Profile::Store` (still no `socket`, no `connect`, no `io_uring`, no `ioctl`, no `ptrace`, no network namespace access, Landlock read-write only on `/db`).
3. Run `store_host` inside the full Store sandbox (`systemd` scope + `bwrap` + `frt-launch --profile store`), and run a store-mode `frt-escape` verifying the store cannot reach the network, cannot create sockets, cannot read `/home` or a second database directory `/db2`, and cannot execute other programs.

**Exit check.** Real `frt-store` operations (open, install, query, submit by key and SQL, index build, checkpoint, `VACUUM`, reopen after restart) all succeed inside the Store sandbox with 0 refused syscalls. Store-mode `frt-escape` confirms zero network access, zero socket creation and zero access outside `/db`.

## 10. F — Broker B1 and planted mistakes

Depends on phases A to C of [ipc_plan.md](ipc_plan.md).

1. Define the minimal B1 `Broker` interface (`.frt` IDL compiled by `frt-ipc-gen`, subset of [broker section 5](../specs/frt_broker.md#5-interface)):
   - `RequestDatabase(name: text) -> Granted(channel: handle<channel>) | Denied`
   - And a minimal B1 `StoreControl` interface (broker -> store): `AddApp(app_id: u64, channel: handle<channel>) -> Ok | Denied`, plus a minimal B1 `Database` interface (app -> store): `Query(...)` and `Submit(...)` wired straight to `frt-store`.
2. Create `crates/frt-broker`:
   - Loads a `FixedConfig` (one store with database directory + schema + grants per app; one or more apps with binary path, `jit` flag, `Limits`, and granted databases).
   - Runs `StartupChecks::run` (including `frt-escape --quick`) before launching any app or store.
   - Launches the store and apps in their sandboxes (`frt.slice` scopes), keeping `SO_PASSRIGHTS = 0` on the broker's and store's socket ends.
   - Runs one `epoll` loop multiplexing all `Broker` IPC channels and all `SECCOMP_RET_USER_NOTIF` listener FDs (`listener.rs`):
     - Replies `-EPERM` to every refused syscall, tracks `(total, distinct_nrs)` per app, emits a warning when distinct refused calls exceed a threshold (default 8), and stops any app that floods refused syscalls (> 1,000/s in normal mode, disabled for `frt-escape --full`) so a hostile app cannot starve the broker.
   - On `RequestDatabase`: if granted by `FixedConfig`, creates `ChannelPair::service_to_app()`, sends the store end to the store via `StoreControl::AddApp`, and replies `Granted(app_end)` — then steps out of the way. If not granted, replies `Denied`.
   - On `Drop` / shutdown: stops every transient `.scope` unit and verifies zero child processes remain.
3. End-to-end B1 tests (`tests/b1.rs`):
   - **No-grant app:** asks for the database -> gets `Denied`; tries `frt-escape --full` -> 0 breakouts; broker records exact refused syscall counts and stays responsive.
   - **Granted app:** gets a direct channel to the sandboxed `frt-store`, runs queries and change batches, cannot read hidden columns/rows (`frt-store` + `fdb` enforce rights), and keeps talking to the store even while the broker is idle.
   - **Startup refusal:** broker refuses to start apps when given a broken launcher (simulating a sandbox regression that lets `frt-escape --quick` succeed) or a setuid `bwrap`.
   - **Hostile refused-syscall flooder:** one app loops `socket()` continuously while a second honest app keeps getting timely `Broker` replies (< 5 ms).
4. **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail the tests:

   | # | Mistake |
   | --- | --- |
   | 1 | Omit `--unshare-net` in `bwrap` |
   | 2 | Omit `--unshare-pid` in `bwrap` |
   | 3 | Omit `--disable-userns` in `bwrap` |
   | 4 | Omit `--cap-drop ALL` in `bwrap` |
   | 5 | Bind `/usr/bin` or full `/dev` instead of `/usr/lib` + `/dev/null` |
   | 6 | Omit Landlock `FS` write/execute restrictions |
   | 7 | Omit Landlock `SCOPE` (`ABSTRACT_UNIX_SOCKET` / `SIGNAL`) |
   | 8 | Omit `PR_SET_MDWE` in `Profile::App` |
   | 9 | Omit the x86_64 / x32 check in `bpf.rs` |
   | 10 | Return `EPERM` instead of `ENOSYS` for `clone3` |
   | 11 | Allow `clone` without `CLONE_THREAD` |
   | 12 | Omit Filter 2 blocking `sendmsg` |
   | 13 | Omit `close_range` in `frt-launch` |
   | 14 | Inherit the host environment instead of empty `envp` |
   | 15 | Skip the setuid check on `bwrap`, or ignore a failing `frt-escape --quick` |
   | 16 | Hand a store channel to an app with no grant, or omit `SO_PASSRIGHTS = 0` |

**Exit check.** All B1 end-to-end tests, `frt-escape --full`, `tests/layers.rs`, and the flooder test pass. All 16 planted mistakes are caught, and the unaltered control copy has zero findings.

## 11. G — Measure and decide

On an idle computer:

1. **Startup times** (median and max of 40 runs):
   - `bwrap` + `frt-launch` + small app (no scope),
   - full launch with `systemd-run --user --scope` + `bwrap` + `frt-launch` + listener handoff,
   - `frt-escape --quick` at broker startup,
   - sandboxed `frt-store` start, open and first query over the direct channel.
2. **Syscall overhead:** compare a CPU/IPC workload inside the full `App` sandbox vs unsandboxed, and measure `USER_NOTIF` latency on 1,000 refused syscalls.
3. **Idle wakeups:** broker + 1 idle app + 1 idle store over 60 s (via `/proc/<pid>/task/*/schedstat` and `voluntary_ctxt_switches`) — must be 0 wakeups and 0 processor time.
4. **Refused-syscall flood:** 1 flooding app + 1 honest app on the broker — measure honest-app latency and verify the flooder is stopped or throttled.
5. Write `sandbox_broker_b1_results.md`, and update [frt_sandbox.md](../specs/frt_sandbox.md) and [frt_broker.md](../specs/frt_broker.md) wherever anything differed.
6. **The design has to change before B2** if:
   - `frt-escape --quick` takes more than **0.5 s** at broker startup,
   - full app sandbox launch takes more than **100 ms** median (in which case switch from `systemd-run` subprocess to direct systemd D-Bus),
   - a hostile app flooding refused syscalls can delay an honest app's broker calls by more than **5 ms**,
   - any idle sandboxed process or the broker wakes up while idle, or
   - any breakout in `frt-escape` succeeds.

## 12. Checks for every phase

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets -p frt-sandbox -p frt-launch -p frt-escape
cargo test --locked --all-targets -p frt-broker                  # from F
```

- Run tests with `CARGO_TARGET_DIR=/var/tmp/frt/target` on a local disk so `bwrap` binds fast local binaries rather than a network mount.
- After every test run, verify `systemctl --user list-units 'frt-*.scope'` shows zero leftover scopes.
- Copies with planted mistakes get their own `CARGO_TARGET_DIR`.
- Each phase leaves everything passing and is one commit.

## 13. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| `fdb` or glibc calls an unexpected syscall inside the Store or App sandbox | D and E, real workloads | Profile with `strace -f -c` first; add only justified syscalls to `profiles.rs` with a test and reason |
| Two stacked filters or `SECCOMP_RET_USER_NOTIF` interact poorly with `frt-launch` or freezing | B and F | Verified on kernel `7.0.0-56` in section 2; test freezing a scope while a `USER_NOTIF` is active in B3 |
| Hostile app floods `USER_NOTIF` with refused syscalls to starve the broker | F and G, flooder test | Per-app refused-syscall rate limit in `listener.rs`; stop flooders promptly |
| Defense-in-depth silently degrades because another layer masks a bug | D and F, `tests/layers.rs` | Test every layer alone as well as stacked together |
| Transient `.scope` units leak after a test crash or broker panic | C and F | Use `CollectMode=inactive-or-failed`, `--die-with-parent`, and `stop_scope` in `Drop` |
| Writable `memfd` buffers bypass `PR_SET_MDWE` on dynamically linked apps | D and [D5](#4-decisions) | Explicitly tested and tracked in D5; switch to static linking if stronger runtime-code prevention is required |
