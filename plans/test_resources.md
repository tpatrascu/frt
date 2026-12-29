# What the tests need

Measured on 2026-12-29 during [phase C of Y3](sync_y3_results.md#c--the-store-signs-sends-and-receives), because the computer went down while five test programs ran next to each other. This helps to choose how many can run at once.

**Computer:** a virtual machine with 16 processors of an AMD Ryzen 7 1700X (which has 8 cores with 2 threads each), 44 GB of memory and no swap. `/tmp` is in memory and can grow to 23 GB, so files there count as memory.

## Why the computer went down

**Not known.** The log of the virtual machine shows an ordinary shutdown that began at 13:41:56, and no lack of memory before it. The only programs that were killed for their memory belong to sandbox tests that do this on purpose, with a limit of 64 MB. If the cause was outside of the virtual machine, its log cannot show it.

## First measurements

One test program at a time, debug build, 4 test threads, 6 processors, at most 10 GB:

| What | Measured |
| --- | --- |
| `broken` and `build` of `frt-cli`, which run `cargo` and `rustc` | 1.0 to 3.7 processors in 20 s, up to 3.4 GB. A single `rustc` took 1.2 GB |
| Files in `/tmp` at that time | 2 MB |
| Waiting for the disk at that time | None |
| Memory of the whole computer that was free | 41 to 43 of 44 GB |

So one program at a time leaves most of the computer unused, and memory was not close to a limit.

## Each test program

Debug build, 4 test threads, 6 processors. Other programs ran on the same computer meanwhile, so the times are rather too long.

**Memory is the highest value of the whole program with all its children, and includes files that Linux keeps in memory.** Linux can give those up again, so the real need is lower. Sandboxes that a test starts through systemd are not included.

| Program | Time | Processors on average | Highest memory |
| --- | --- | --- | --- |
| `frt-cli` `new` | 198 s | 1.6 | 3.4 GB |
| `frt-cli` `broken` | 207 s | up to 3.7 | 3.4 GB |
| `frt-cli` `build` | 293 to 440 s | 1.4 | 3.1 GB |
| `frt-cli` `needs` | 139 s | 0.8 | 1.7 GB |
| `frt-store` `memory` | 215 s | 1.0 | 1.4 GB |
| `frt-store` unit tests | 329 s | 2.4 | 1.3 GB |
| `frt-box` `random_shelf` | 4 s | 4.2 | 1.0 GB |
| `frt-store` `two_stores` | 81 s | 1.9 | 0.8 GB |
| `frt-sync` unit tests | 443 s | 2.4 | 0.5 GB |
| `frt-broker` `b2_crash` | 22 s | 1.1 | 0.4 GB |
| `frt-ui` `toolkit` | 46 s | 1.7 | 0.3 GB |
| `frt-app` `remote` | 32 s | 1.1 | 0.2 GB |
| `frt-server` `crash_200_kills` | 66 s | 0.5 | 0.1 GB |
| `frt-broker` `b3` | 48 s | 0.3 | 0.1 GB |
| All others | At most 40 s each | At most 3.6 | At most 0.25 GB each |

How much they write to the disk could not be measured, because Linux does not count that for programs of a user here.

## Simulations and release builds

| What | Time | Processors on average | Highest memory |
| --- | --- | --- | --- |
| Release build of `frt-sim`, 8 jobs | 104 s | 4.9 | 3.2 GB, both builds |
| Release tests of three crates, 8 jobs | 149 s | 7.2 | See above |
| Debug build of three crates with a new build folder, 5 jobs | 188 s | 2.5 | 5.2 GB |
| `build` of `frt-cli` with a new build folder | 24 min | 3.0 | 10 GB, which was the limit. It went on without an error |
| 100,000 `twins` in 8 processes | 55 min | 5.6 together | 1.0 GB together |
| 500 `world` with fdb | 533 s | 1.0 | 0.2 GB |
| 1,000 `statements` | 412 s | 0.9 | 0.1 GB |
| 500 `live` | 359 s | 1.0 | 0.1 GB |
| 500 `apps` | 62 s | 1.1 | 0.1 GB |
| `sync-hostile` | 2 s | 1.0 | 0.6 GB |
| `frt-sim` tests in a release build | 126 s | 2.6 | 0.8 GB |

**One simulation uses one processor.** Several processes with different `--seed` are the only way to use more.

## How to run them

- **Only compilers need much memory,** so the number of builds at the same time decides. That includes the tests of `frt-cli`, which build apps.
- **Two groups at once were fine:** test programs one after another on 6 processors, and 8 simulations on 8 others. 38 to 43 of 44 GB stayed available, and 2 processors stayed free for the desktop.
- **Limits that hold in any case:** `systemd-run --user --scope -p MemoryMax=10G -p MemorySwapMax=0 taskset -c 0-5 …`. Files in `/tmp` count too. If a program needs more, Linux ends it, and not the computer.
- **Tests with time limits** fail if simulations or compilers use the same processors. `hostile` of `frt-store` and all measurements need the computer for themselves.
- **`target/` had 210 GB** on this computer. `cargo` never deletes old files there.
