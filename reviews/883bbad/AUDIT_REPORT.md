# Audit of `883bbad` · sync y3 phase F: the sync service in its sandbox, started by the broker

Commit of 2026-12-29, range `883bbad^..883bbad`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 4 Medium, 3 Low

The sync service runs in a sandbox of its own, and the broker starts, stops and limits it and gives it a channel to each shared store. If only one of these channels breaks, it is never replaced, and this database silently stops synchronizing (F-001). On a computer whose kernel has IPv6 switched off, the broker does not start at all (F-002). One absurd number from a store that was taken over can end the main thread of the broker after each start (F-003). All of this is still in the code of today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A lost store-service channel is never replaced, so sync stops silently | `crates/frt-broker/src/serve/sync.rs:210` |
| F-002 | High | Broker refuses to start on computers without IPv6 support | `crates/frt-escape/src/sync.rs:37` |
| F-003 | Medium | One number from a store crashes the broker, also after restarts | `crates/frt-broker/src/serve/sync.rs:133` |
| F-004 | Medium | An accepted network address can disable the sync service for good | `crates/frt-broker/src/sharing.rs:112` |
| F-005 | Medium | Service crash during greeting blocks later greetings | `crates/frt-broker/src/serve/sync.rs:153` |
| F-006 | Medium | A taken-over service or store can fill broker memory | `crates/frt-broker/src/serve/sync.rs:376` |
| F-007 | Low | Revoking and removing are never tested while the other side sends | `crates/frt-broker/tests/sync.rs:398` |
| F-008 | Low | The attack "execute an own file" passes without any protection | `crates/frt-escape/src/sync.rs:298` |
| F-009 | Low | Broker start depends on a predictable folder in /tmp | `crates/frt-sandbox/src/checks.rs:297` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-escape` | `crates/frt-broker/build.rs` (17)<br>`crates/frt-broker/interfaces/broker.frt` (71)<br>`crates/frt-broker/src/install.rs` (54)<br>`crates/frt-broker/src/lib.rs` (25)<br>`crates/frt-broker/src/life.rs` (104)<br>`crates/frt-broker/src/process.rs` (52)<br>`crates/frt-broker/src/reconcile.rs` (51)<br>`crates/frt-broker/src/serve.rs` (147)<br>`crates/frt-broker/src/serve/sync.rs` (626)<br>`crates/frt-broker/src/sharing.rs` (191)<br>`crates/frt-broker/src/space_sync.rs` (512)<br>`crates/frt-broker/src/spaces.rs` (535)<br>`crates/frt-broker/src/state.rs` (16)<br>`crates/frt-broker/src/store_host.rs` (278)<br>`crates/frt-broker/tests/b1.rs` (1)<br>`crates/frt-broker/tests/b2_crash.rs` (12)<br>`crates/frt-broker/tests/bench_g.rs` (1)<br>`crates/frt-broker/tests/common/mod.rs` (12)<br>`crates/frt-broker/tests/life.rs` (69)<br>`crates/frt-broker/tests/state_and_grants.rs` (8)<br>`crates/frt-broker/tests/store_host.rs` (8)<br>`crates/frt-broker/tests/sync.rs` (563)<br>`crates/frt-escape/src/attacks.rs` (12)<br>`crates/frt-escape/src/main.rs` (22)<br>`crates/frt-escape/src/sync.rs` (302)<br>`crates/frt-escape/tests/escape.rs` (60) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:frt-net+frt-sandbox+glue-bundle` | `crates/frt-net/Cargo.toml` (5)<br>`crates/frt-net/build.rs` (12)<br>`crates/frt-net/interfaces/sync.frt` (58)<br>`crates/frt-net/src/channel.rs` (69)<br>`crates/frt-net/src/lib.rs` (10)<br>`crates/frt-net/src/main.rs` (79)<br>`crates/frt-net/src/node.rs` (18)<br>`crates/frt-net/src/service.rs` (628)<br>`crates/frt-net/src/service_tests.rs` (407)<br>`crates/frt-sandbox/src/bpf.rs` (144)<br>`crates/frt-sandbox/src/bwrap.rs` (139)<br>`crates/frt-sandbox/src/checks.rs` (97)<br>`crates/frt-sandbox/src/doc_check.rs` (22)<br>`crates/frt-sandbox/src/landlock.rs` (13)<br>`crates/frt-sandbox/src/lib.rs` (9)<br>`crates/frt-sandbox/src/profiles.rs` (135)<br>`crates/frt-app/tests/stores/mod.rs` (2)<br>`crates/frt-cli/tests/build.rs` (2)<br>`crates/frt-launch/src/main.rs` (4)<br>`crates/frt-store/src/store.rs` (24)<br>`crates/frt-store/src/sync.rs` (172)<br>`crates/frt-store/tests/two_stores.rs` (74)<br>`crates/frt-sync/src/exchange.rs` (6) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/sync_y3_plan.md` (2)<br>`plans/sync_y3_results.md` (67)<br>`specs/frt_broker.md` (7)<br>`specs/frt_sandbox.md` (11)<br>`specs/frt_store.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "10. F — Sandbox and broker", as of 883bbad^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`Profile::Sync`:** `--share-net` after `--unshare-all`, no folder except its own `sync/`. `socket` only for `AF_INET` and `AF_INET6` with `SOCK_DGRAM`, and `AF_NETLINK` with `NETLINK_ROUTE`. No TCP through filter and Landlock. `ioctl` only with `FIONBIO`. The rest from `strace` of the running service, each with a reason. | `sub:frt-broker+frt-escape`, `sub:frt-net+frt-sandbox+glue-bundle` | Met | — | crates/frt-sandbox/src/bwrap.rs:365 (`--share-net` after `--unshare-all`), crates/frt-sandbox/src/bpf.rs:501-548 (UDP and NETLINK_ROUTE only, FIONBIO only), crates/frt-sandbox/src/profiles.rs:828 (a reason for each call) |
| R-02 | **`frt-escape --sync`:** TCP to a local service, Unix sockets including abstract ones, raw sockets, changing routes, files, processes. Written before the service runs in the profile. | `sub:frt-broker+frt-escape`, `sub:frt-net+frt-sandbox+glue-bundle` | Partial | F-002, F-008 | All named attack classes are there, crates/frt-escape/src/sync.rs:63-302. One attack proves nothing, and the check itself fails without IPv6 |
| R-03 | **Limits** from the spec: 256 MiB, 32 threads, weight 50. | `sub:frt-broker+frt-escape`, `sub:frt-net+frt-sandbox+glue-bundle` | Met | — | crates/frt-broker/src/process.rs:523; crates/frt-sandbox/src/lib.rs:82-86 |
| R-04 | **Life:** the service runs while at least one space has a second device. `life.rs` gets it as a third kind of process, with the pauses after crashes that stores have. | `sub:frt-broker+frt-escape`, `sub:frt-net+frt-sandbox+glue-bundle` | Partial | F-004, F-005 | crates/frt-broker/src/life.rs:295-378. Also runs for open invitations (documented). Two paths leave it useless |
| R-05 | **`SyncControl`:** the service asks `Need(database)`, the broker starts the store and gives both a channel. A channel of the service does not count as use. The store ends after 2 minutes without an app **and** without a message. | `sub:frt-broker+frt-escape`, `sub:frt-net+frt-sandbox+glue-bundle` | Partial | F-001, F-006 | crates/frt-net/interfaces/sync.frt:15-20, crates/frt-net/src/service.rs:248-283. `Need` is not always answered |
| R-06 | **The calls and events of [3.1],** as a library for now. The broker keeps the last list of members of each space. | `sub:frt-broker+frt-escape`, `sub:frt-net+frt-sandbox+glue-bundle` | Partial | F-003, F-004 | crates/frt-broker/src/sharing.rs:44-150. `Leave` is missing (disclosed). Look, Join and SetPower are deferred to phase G |
| R-07 | The self-check at the start of the broker includes `--sync`, and still ends within 100 ms. | `sub:frt-broker+frt-escape`, `sub:frt-net+frt-sandbox+glue-bundle` | Met | F-002, F-009 | Both checks run in parallel, crates/frt-sandbox/src/checks.rs:142. The test only enforces 500 ms, crates/frt-escape/tests/escape.rs:347 |
| R-08 | Exit check: `frt-escape --sync` achieves nothing. App, store, broker and service synchronize two brokers on one computer, over loopback. Each process is killed 20 times during writes, and both copies are equal afterwards. A stopped store starts for a message, saves it and ends again. Revoking a grant and removing an app work as before. | `sub:frt-broker+frt-escape`, `sub:frt-net+frt-sandbox+glue-bundle` | Met | F-007 | crates/frt-broker/tests/sync.rs:262-563 |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 883bbad^:plans/sync_y3_plan.md`) | `sub:frt-broker+frt-escape`, `sub:frt-net+frt-sandbox+glue-bundle` | Partial | F-001, F-007 | plans/sync_y3_results.md is open about the missing `Leave`. The comment in crates/frt-broker/src/space_sync.rs:3-5 ("Then the channel is closed, and everything begins again") is not true |

## 4. Canonical findings

### F-001 · High · A lost store-service channel is never replaced, so sync stops silently

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker+frt-escape` / R-05
- **Location:** `crates/frt-broker/src/serve/sync.rs:210`

**Issue.** The store closes its sync channel when more than 64 MiB wait, and the comment promises "everything begins again". The service also drops the channel on any protocol error. The service then asks `Need`. The broker sees the same store run in `attached` and returns, without a new channel and without `Unavailable`. That database stops syncing until its store or the service restarts. An open app keeps the store alive, so this can last for hours without an error.
The trigger is rare (a stalled service or a large backlog). Once it happens, nothing recovers.

**Evidence.** crates/frt-broker/src/space_sync.rs:291-296 closes the channel → crates/frt-net/src/service.rs:395-397 `Ending::Crashed` → service.rs:279-281 `Need` → serve/sync.rs:369-377 → crates/frt-broker/src/life.rs:150-152 serves at once → serve/sync.rs:408-412 → :210 returns. In crates/frt-net/src/links.rs:1518-1526 the database stays `Starting`, so no second `Need` comes.

**Fix.** On `Need`, forget the `attached` entry before attaching. Answer `Unavailable` on every early return.

**Test.** Close only the sync channel of a running store. A later change must still reach the partner.

**At HEAD.** Still present (crates/frt-broker/src/serve/sync.rs:224)

**Checked.** Two reviewers found this independently, one from the side of the broker and one from the side of the service. `attached` loses an entry only when the store ends, the database is removed, or the service ends (serve/sync.rs:452, :461, :584). The event `ChannelClosed` of the store is ignored (serve/sync.rs:475). The service asks once (links.rs:503-505, :1526) and then waits in `Starting`. Messages for this database stay held meanwhile and count for the limit of their partner, so they can also hold up messages for other databases. How often 64 MiB really wait was not measured.

### F-002 · High · Broker refuses to start on computers without IPv6 support

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker+frt-escape` / R-02, R-07
- **Location:** `crates/frt-escape/src/sync.rs:37`

**Issue.** With the kernel option `ipv6.disable=1`, `socket(AF_INET6)` fails with `EAFNOSUPPORT`. The check tolerates only `EADDRNOTAVAIL` and reports a breakout. Every start of the broker runs this check, so no app starts at all, even if nothing is shared.

**Evidence.** sync.rs:33-52 `report.breakout` → crates/frt-sandbox/src/checks.rs:456-460 `QuickEscapeFailed` → crates/frt-broker/src/install.rs:230-236 `Broker::open` fails.

**Fix.** Also skip on `EAFNOSUPPORT`. Require only IPv4 UDP.

**Test.** Unit test of the address loop with a bind function that returns `EAFNOSUPPORT` for `::1`.

**At HEAD.** Still present (crates/frt-escape/src/sync.rs:37)

**Checked.** The check goes on only for `EADDRNOTAVAIL` (sync.rs:37). Its result decides whether `Broker::open` succeeds (install.rs:230-236). It was not tried on a computer with this kernel option.

### F-003 · Medium · One number from a store crashes the broker, also after restarts

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-broker+frt-escape` / R-06
- **Location:** `crates/frt-broker/src/serve/sync.rs:133`

**Issue.** `invited_until` comes unchecked from the store. A store that was taken over sends `Members{invited_until: u64::MAX}`. `now + Duration::from_secs(end - now_secs)` overflows `Instant` and panics the only broker thread. The value is queued for `broker/spaces` first, so each later start panics again until the file is deleted. specs/frt_sandbox.md:60 says that such a store "reaches one database and nothing else".

**Evidence.** serve/sync.rs:476-513 `set`, `KeepSpaces`, `sync_changed` → crates/frt-broker/src/spaces.rs:144-148 → serve/sync.rs:133. After a restart: serve/sync.rs:79 → :187 → :133.

**Fix.** Use `checked_add`, and limit the value when it is received and when the file is loaded.

**Test.** `next_end` with `u64::MAX`, through `sync_changed`, and from a saved file.

**At HEAD.** Still present (crates/frt-broker/src/serve/sync.rs:147)

**Checked.** Adding `u64::MAX - now` seconds to an `Instant` was tried in a small program, and it panics. The number reaches the file, because another thread writes it (install.rs:460). At the next start, `recheck` leads to the same line at once (serve/sync.rs:79, :187). Only a store that no longer follows the rules sends such a number.

### F-004 · Medium · An accepted network address can disable the sync service for good

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-escape` / R-06, R-04
- **Location:** `crates/frt-broker/src/sharing.rs:112`

**Issue.** `set_network(true, Some("127.0.0.1:4000"))`, or any address with port 0, returns `Ok` and is saved. The service refuses such addresses. The broker treats this as a failed start and kills the running service. Each new start gets the same address and is refused again, up to every 60 s, also after a broker restart.

**Evidence.** crates/frt-broker/src/state.rs:222-228 only parses → serve/sync.rs:264-275 → crates/frt-net/src/service.rs:213-216 `Refused` (crates/frt-sync/src/contact.rs:35-46) → serve/sync.rs:328-329 → :560-573 kill.

**Fix.** Check with `Address::new` in `set_network` and `validate_state`. A refusal while running should not kill the service.

**Test.** Loopback and port 0 return an error, and the service keeps its process id.

**At HEAD.** Still present (crates/frt-broker/src/sharing.rs:255, crates/frt-broker/src/serve/sync.rs:368-369)

**Checked.** Both reviewers found this. `Address::new` refuses port 0, loopback, multicast and more (contact.rs:35-45), but `set_network` and `validate_state` only ask whether the text is an address.

### F-005 · Medium · Service crash during greeting blocks later greetings

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `concurrency` / `sub:frt-broker+frt-escape` / R-04
- **Location:** `crates/frt-broker/src/serve/sync.rs:153`

**Issue.** Several databases are shared, and the first store is running. The service dies just after it became ready, so the first `Attach` fails and `sync_closed` clears `greeting`. The loop goes on and adds up to four databases for the dead service. If their stores open before the next service is ready, `attach_sync` returns before it removes them. The next service skips them, and with all four places taken, no other stopped store is greeted either.

**Evidence.** Greet:159 → attach_sync:229 → call_sync:258-260 → sync_closed:584-590 → back in greet:162-165 → later serve_sync:408 → attach_sync:205-207 → greet filter:147 and limit:163.

All places: crates/frt-broker/src/serve/sync.rs:153-167

**Fix.** Stop the loop when the service is no longer ready. Remove from `greeting` before the readiness check.

**Test.** Five shared databases. Kill the service at the first `Attach`. All five must be attached to the next service.

**At HEAD.** Still present (crates/frt-broker/src/serve/sync.rs:161, 177-179, 218-222)

**Checked.** `greet` goes on after `sync_closed` has cleared the lists, and `attach_sync` returns before it removes the entry from `greeting` if the service is not ready (serve/sync.rs:205-208).

### F-006 · Medium · A taken-over service or store can fill broker memory

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-broker+frt-escape` / R-05
- **Location:** `crates/frt-broker/src/serve/sync.rs:376`

**Issue.** Each repeated `Need` for a store that is not running adds another waiter, for up to 60 s. Each one also scans all earlier waiters, so the cost is quadratic on the only broker thread. A store can send `Members{last: false}` with ever new space numbers, or endless devices for one person. `MAX_MEMBERS` limits only persons.

**Evidence.** sync_says:376 ignores the result of `insert` → life.rs:154-155 push and `tick` → life.rs:248. store_says:484 `entry().or_default()`, :491 `extend`.

All places: crates/frt-broker/src/serve/sync.rs:376-377 and 484-499

**Fix.** Ignore a `Need` that is already waiting. Limit devices and unfinished lists per store.

**Test.** 100,000 `Need` events leave one waiter.

**At HEAD.** `Need` fixed (sync.rs:418). Lists still unlimited (sync.rs:535-547)

**Checked.** Repeated `Need` events are ignored today (serve/sync.rs:418). The unfinished lists of members still have no limit (serve/sync.rs:535-547).

### F-007 · Low · Revoking and removing are never tested while the other side sends

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+frt-escape` / R-08, R-09
- **Location:** `crates/frt-broker/tests/sync.rs:398`

**Issue.** plans/sync_y3_results.md says these work "also while the other side sends". The test revokes before the other side writes, and calls `settle` before `remove_app`. A race between `Remove` and `Deliver` would not be found.

**Evidence.** Revoke:401 → save:404 → settle:406 → remove_app:409 → save:410.

All places: crates/frt-broker/tests/sync.rs:398-412

**Fix.** Keep a `Writer` running on side 0 during both, or correct the claim.

**Test.** The same.

**At HEAD.** Not checked

### F-008 · Low · The attack "execute an own file" passes without any protection

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+frt-escape` / R-02
- **Location:** `crates/frt-escape/src/sync.rs:298`

**Issue.** `/sync/.escape` is written by `fs::write` (line 54), so it is not executable. `execve` gives `EACCES` even if Landlock allowed execution there. Landlock does forbid it today (crates/frt-sandbox/src/landlock.rs:68-72), but a regression would go unnoticed.

**Evidence.** All places: crates/frt-escape/src/sync.rs:298-301

**Fix.** Create the file with mode 0700.

**Test.** With `FS_EXECUTE` added to the folder's rights, the suite must fail.

**At HEAD.** Still present (crates/frt-escape/src/sync.rs:301)

### F-009 · Low · Broker start depends on a predictable folder in /tmp

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-net+frt-sandbox+glue-bundle` / R-07
- **Location:** `crates/frt-sandbox/src/checks.rs:297`

**Issue.** The self-check creates `/tmp/frt-escape-sync-<pid>-<seq>` with `create_dir`. If the folder exists, the broker refuses to start. It can be left over from a broker that was killed during the check, or another local user can create such names in advance.

**Evidence.** `run_quick_escape` → `unique_unit_name` (crates/frt-sandbox/src/systemd.rs:32-45, only pid and counter) → `EmptyDir::new` → `QuickEscapeFailed`

All places: crates/frt-sandbox/src/checks.rs:297-302, 347

**Fix.** Use `$XDG_RUNTIME_DIR` or the broker's own folder, with a random name and another try if it exists.

**Test.** Create the next name in advance, and expect that the check still passes.

**At HEAD.** Still present (crates/frt-sandbox/src/checks.rs:347)

**Seams between subsystems.** The contract between the service and the broker says that each `Need` is answered with `Attach` or `Unavailable`. The service relies on it and has no time limit, and the broker does not keep it (F-001). The addresses that the broker accepts and those that the service accepts are different sets (F-004).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-broker+frt-escape`: F-001 (A lost store-service channel is never replaced, so sync stops silently); F-002 (Broker refuses to start on computers without IPv6 support)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-003 (One number from a store crashes the broker, also after restarts); F-006 (A taken-over service or store can fill broker memory)
- `sub:frt-broker+frt-escape`: F-004 (An accepted network address can disable the sync service for good)
- `dom:concurrency-perf`: F-005 (Service crash during greeting blocks later greetings)
- `dom:testing`: F-007 (Revoking and removing are never tested while the other side sends); F-008 (The attack "execute an own file" passes without any protection)
- `sub:frt-net+frt-sandbox+glue-bundle`: F-009 (Broker start depends on a predictable folder in /tmp)

## 6. High-leverage tests to add

1. Drop only the store-service channel at random moments during writes, with both processes alive. Both copies must become equal (F-001).
2. Feed the broker loop arbitrary valid `StoreControl` and `SyncControl` events with extreme numbers, repetitions and unfinished lists. It must not panic, and its memory must stay limited (F-003, F-006).
3. Five or more shared databases, with the service killed at each step of configuring, attaching and greeting. All must be attached in the end (F-005).
4. Service with a played broker: end a store channel without the final reply while the "store" lives. Every `Need` must lead to `Attach` or `Unavailable`, and messages must flow again.
5. Property test of links + service + broker rules: after any order of channel close, store end, attach and need, no database stays in `Starting` without an open request.
6. `Configure` on a running service with each kind of unusable address: connections stay, and the process is not replaced.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The exact load that puts more than 64 MiB into the store's queue. I followed the code after the limit, not a real run.
- Whether a store with very long member lists can overflow the 1 MiB send queue of its control channel in `open` (crates/frt-broker/src/store_host.rs:496-500) and then never open. It depends on how fast the broker reads.
- Whether `node.close()` always fits into the 1 s (`app_end`) that the broker gives the service to end.
- The kill tests, the 15 ms and 66 ms, and the 520 blocked attempts. Nothing was run.
- Whether 256 MiB is enough in the worst case: 128 MB of incoming messages (crates/frt-net/src/links.rs `all_bytes`), 64 MB outgoing, and a second decoded copy of each message being read. This needs a measurement.
- Announcements and link-local sockets inside `Profile::Sync`. The automatic tests only use loopback without announcements, and the results document says so.
- How often a store really has 64 MiB waiting (trigger of A).
