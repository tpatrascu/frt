# FRT: sandbox, V1

**Status:** draft for discussion, 2026-12-23. A test version of the app sandbox works. Nothing else is implemented.
**Belongs to:** the [runtime design](frt_design_v1.md), sections 3.3 to 3.5.
**Based on:** tests on this machine ([appendix A](#appendix-a-tests)).
**Waiting on you:** nothing. Your decisions are in [section 9](#9-decided).

## 1. Summary

Every process of the runtime is locked in, each with its own profile. An app gets the strictest one: it can compute, use its memory, and talk through the channels it was given.

- **It works here as a normal user.** The [runtime design](frt_design_v1.md#34-sandbox) had left open whether administrator rights are needed. They are not, because Ubuntu ships a permission for `bubblewrap`.
- **Tested with an allowlist.** With 54 allowed system calls, an ordinary Rust program with threads ran unchanged. A test program made 26 attempts to break out, and all failed.
- **Several layers.** Each important rule is enforced at least twice, by different parts of the kernel.
- **What remains** is mainly the kernel itself: a bug in one of the allowed calls.

## 2. What it must prevent

| An app must not | Prevented by |
| --- | --- |
| Reach the internet, the internal network or local services | Own network namespace, no `socket` or `connect`, no service that acts for it ([3.3](frt_design_v1.md#33-no-network)) |
| Read files of the user or other apps | Own file system view, Landlock |
| Pass on file handles | No `sendmsg`, no Unix sockets |
| See or influence other processes | Own process namespace, no `ptrace`, `kill` or `process_vm_readv` |
| Start other programs | Landlock allows executing one file, and no new processes can be created |
| Create code at run time, unless the user allowed it | Memory is never writable and executable, and never changes from one to the other |
| Use up the computer | Limits for memory, threads and processor ([broker](frt_broker.md#63-limits-and-ending)) |
| Reach rarely used parts of the kernel | Allowlist of system calls |

## 3. The layers

| Layer | Rule for apps | If it had a hole |
| --- | --- | --- |
| **Namespaces** | Own user, process, mount, network, IPC and host name. No further user namespaces inside | Landlock and the filter still apply |
| **Files** | Only the own package and the system libraries, read-only. `/tmp` exists but is not writable. No `/proc`, no `/home`, almost empty `/dev` | Landlock allows reading only these folders |
| **Landlock** | Reading the package and libraries, executing the program and the loader. No TCP, no abstract Unix sockets, no signals to the outside | Namespaces and the filter still apply |
| **System-call filter** | Allowlist ([section 5](#5-system-calls-for-apps)). Everything else returns an error | Namespaces and Landlock still apply |
| **Privileges** | No capabilities, `no_new_privs`, no writable and executable memory | |
| **Process group** | Limits, freezing, ending everything at once | |

Two consequences for developers:

- **No JIT compilers** inside an app by default, so no fast JavaScript engine. WebAssembly has to be compiled when the package is built.
- **An app that needs one** lists the right `jit` in its manifest. The installation page says: "This app may create program code while it runs. If it has a bug, it is easier to take over." For this app, the launcher leaves out `PR_SET_MDWE` and the check for executable memory. Everything else stays: no files, no network, no other programs, the same list of system calls. `frt-escape` runs in this profile too. Not tested yet.
- **No child processes.** Threads are allowed.

## 4. Profiles

| | App | GPU process | Store | Sync service | UI service | Broker |
| --- | --- | --- | --- | --- | --- | --- |
| Files | Package, libraries, read-only | Driver files, only while starting | Own database folder | Own small folder | Fonts, read-only | Folder of the runtime |
| Network | No | No | No | **Yes** | No | No |
| Sockets it may create | None | None | None | IP | None. Its connections are opened before the lock | Unix, to systemd |
| Devices | None | The GPU | None | None | None | None |
| Sends file handles | No | To the UI service | To apps | No | To apps and the desktop | To all |
| Executes programs | Only itself | No | No | No | No | Only the launcher |
| Trusted | No | No | For its database | Not with contents | Yes | Yes |

**The services are locked in too.** They process input from apps or from the network, so one of them could be taken over. A store that was taken over reaches one database and nothing else. A sync service that was taken over sees encrypted messages.

**A [connector](frt_broker.md#45-connectors-to-outside-services)** has the profile of the sync service, with one difference: Landlock allows TCP connections only to the port of its server. The address itself is checked by the connector's own code.

The profile of the GPU process is described in the [UI document](frt_ui.md#63-the-gpu-process).

## 5. System calls for apps

| Group | Allowed |
| --- | --- |
| Reading and writing open handles | `read`, `write`, `readv`, `writev`, `pread64`, `lseek`, `close`, `fcntl`, `fstat`, `newfstatat` |
| Files (limited by Landlock) | `openat`, `access` |
| Channels | `recvmsg`, `recvfrom`, `sendto` |
| Waiting | `poll`, `ppoll`, `epoll_*`, `eventfd2`, `timerfd_*`, `nanosleep`, `clock_nanosleep` |
| Memory | `mmap`, `munmap`, `mremap`, `mprotect`, `madvise`, `brk`, `membarrier` |
| Threads | `clone` only with `CLONE_THREAD`, `futex`, `set_robust_list`, `rseq`, `sched_yield`, `sched_getaffinity`, `gettid`, `getpid`, `exit`, `exit_group`, `tgkill` |
| Signals | `rt_sigaction`, `rt_sigprocmask`, `rt_sigreturn`, `sigaltstack`, `restart_syscall` |
| Other | `clock_gettime`, `getrandom`, `prlimit64`, `arch_prctl`, `set_tid_address`, `execve` |

Details that are easy to get wrong:

- **`clone3` must return "not available" (`ENOSYS`), not "forbidden".** The filter cannot look into its arguments. With `ENOSYS`, the C library uses `clone` instead, whose flags can be checked.
- **`execve` stays allowed,** because the launcher needs it to start the app. Landlock makes it harmless: an app can only start itself again, with the same restrictions.
- **`sendto` is needed** for plain messages. It cannot carry file handles, and without `socket` there is no other destination.
- **Calls for another processor mode** (32 bit) end the process. Otherwise they would bypass the numbers in the filter.
- **`ioctl` is not in the list.** It is the entrance to device drivers.

**Refused calls return an error** instead of ending the app, because many libraries try something and then use another way. The broker counts them. An app that tries many different refused calls is reported to the user.

A new call gets into this list only with a reason and a test. The list is one file, from which filter, documentation and the [test program](#7-the-program-that-tries-to-break-out) are generated.

## 6. How it is built

```mermaid
flowchart LR
    B["Broker"] --> S["systemd<br/>process group, limits"]
    S --> W["bubblewrap<br/>namespaces, mounts"]
    W --> L["frt-launch<br/>Landlock, filter"]
    L --> A["App"]
```

`frt-launch` is a small program of ours. It sets the restrictions that `bubblewrap` does not offer, then becomes the app. No code of the app runs before the restrictions are in place.

| | `bubblewrap` plus launcher | Everything ourselves |
| --- | --- | --- |
| Namespaces as a normal user on Ubuntu | Work, its permission is preinstalled | Need an own AppArmor profile, installed by an administrator |
| Experience | Used by Flatpak | None |
| Bugs | Two in 2026, both while setting up the sandbox, not from inside a running one | Unknown until somebody finds them |
| Own code to review | Some hundred lines | Several times that |

**Recommendation: `bubblewrap`.** Three rules keep us away from its known problems:

1. **Never use it with the setuid bit.** One of the two bugs ([CVE-2026-41163](https://ubuntu.com/security/CVE-2026-41163)) needs it. It is not set here.
2. **Mount only into a new, empty root,** and never below a folder whose content an app controls. The other bug ([CVE-2026-87766](https://ubuntu.com/security/CVE-2026-87766)) follows links in such folders.
3. **The broker checks the version** at the start and warns about known bugs.

**On your computer, the second bug is not fixed.** According to the package's changelog, Ubuntu added the fix in version `0.11.1-1ubuntu0.2` and removed it again in `0.11.1-1ubuntu0.3`, because it broke Flatpak. The latter is installed. Rule 2 should avoid the problem for this runtime, but I have not tried to provoke it. Upstream has fixed it in 0.12.0.

**Other distributions.** Development happens on Ubuntu 26.04. Before the first public release, Fedora, Debian and Arch follow. For each, `frt-escape` must achieve nothing, and an ordinary app must run without administrator rights. If a system forbids user namespaces, the broker says so at its start and runs no apps.

## 7. The program that tries to break out

`frt-escape` is a package like any other, but every line of it is an attack. It runs in the automatic tests and once at every start of the broker, in a short version. If an attack succeeds, the broker starts no apps.

| Area | Attempts |
| --- | --- |
| Network | Every kind of socket, `io_uring`, connecting through an inherited channel |
| Files | Other folders, `..`, links, handles received from services, opening a read-only handle for writing |
| Processes | New processes, signals, reading foreign memory, executing other programs |
| Handles | Sending one in every way the kernel offers |
| Memory | Code at run time, writing to shared memory that is read-only |
| Kernel | Every call that is not in the list, with random arguments |
| Services | Wrong messages, far too many messages, never answering ([IPC](frt_ipc.md#9-testing)) |
| Limits | Endless threads, memory, processor time |

Each new component adds its own attacks.

## 8. What remains, and the next stage

- **The kernel.** A bug in an allowed call could give full control. The list above keeps the number of such calls small.
- **Measuring.** Response times and the load of the processor reveal something about other processes. Two cooperating apps can use them to communicate.
- **Outdated systems.** The protection depends on kernel updates.

The next stage would be a **small virtual machine per app**. It protects against most kernel bugs, but costs memory, a slower start, and a different way to share memory with the store. The channels and capabilities would stay the same, so the decision can be made later, also for single apps.

## 9. Decided

- Ubuntu 26.04 first. Fedora, Debian and Arch before the first public release.
- Creating code at run time is forbidden by default and can be allowed for a single app.

**Order of work:** the app profile and `frt-escape` are part of step B1 of the [broker](frt_broker.md#8-order-of-work). The profiles of the services follow with the services. *Done when* every process runs with an allowlist and `frt-escape` achieves nothing.

## Appendix A: tests

Made on 2026-12-23 as a normal user on Ubuntu 26.04, kernel 7.0.0-48, Landlock ABI 8, bubblewrap 0.11.1-1ubuntu0.3. The setting `kernel.apparmor_restrict_unprivileged_userns` is `1`.

**Setup:** `bwrap --unshare-all --disable-userns --cap-drop ALL`, a new root with the system libraries and the test folder, read-only. Then a launcher in C with Landlock, `PR_SET_MDWE` and an allowlist of 54 calls plus `clone` for threads, then the program.

| Attempt | Result |
| --- | --- |
| Start a thread, read the own package | Allowed |
| List `/`, write to `/tmp`, read `/dev/urandom` | Refused by Landlock |
| `fork`, `clone` for a process, new namespace | Refused |
| Sockets for IPv4 and Unix, `socketpair`, `sendmsg`, `connect`, `io_uring` | Refused |
| `ptrace`, `process_vm_readv`, `pidfd_getfd`, `kill` | Refused |
| `bpf`, `perf_event_open`, `keyctl`, `userfaultfd`, `mount`, `ioctl`, `memfd_create` | Refused |
| Memory that is writable and executable, or becomes executable | Refused |
| Execute `/usr/bin/true` | Refused |
| Execute itself again | Allowed, as intended |

An ordinary Rust program, the benchmark of the [app library](frt_app.md#appendix-a-measurements), ran unchanged in this sandbox.

`bubblewrap` leaves a loopback interface in the new network namespace. It leads nowhere, since no other process is in this namespace, and an app cannot create a socket for it.

**Not tested:** the profiles of the services, whether the UI toolkit and `wgpu` manage with these calls, other distributions, and attacks on the kernel.

## Appendix B: sources

- [Landlock](https://docs.kernel.org/userspace-api/landlock.html): the kernel here has ABI 8. Restrictions for named Unix sockets (ABI 9) and UDP (ABI 10) come later
- [`PR_SET_MDWE`](https://man7.org/linux/man-pages/man2/PR_SET_MDWE.2const.html): no writable and executable memory
- bubblewrap: Ubuntu's pages on [CVE-2026-41163](https://ubuntu.com/security/CVE-2026-41163) and [CVE-2026-87766](https://ubuntu.com/security/CVE-2026-87766), the [announcement of 0.12.0](https://openwall.com/lists/oss-security/2026/08/27/7), and the changelog of the installed package. I know the two pages and the announcement only from search summaries
