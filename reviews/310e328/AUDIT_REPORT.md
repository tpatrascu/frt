# Audit of `310e328` · sync y3 phase E step 1: devices find each other in the local network

Commit of 2026-12-29, range `310e328^..310e328`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 3 Low

Devices find each other in the local network with a small signed packet, tested in network namespaces. The rest of phase E is openly named as not done yet. Three mistakes can delay or prevent finding a device: a socket that stays dead after an interface was made again (F-001), asking that starts anew with each container (F-002), and one common limit for signatures (F-003). All are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Recreated interface keeps a dead IPv4 socket forever | `crates/frt-net/src/announce.rs:158` |
| F-002 | Medium | Unrelated interface changes restart 30 seconds of asking | `crates/frt-net/src/announce.rs:494` |
| F-003 | Medium | One shared signature budget lets others hide real devices | `crates/frt-net/src/announce.rs:46` |
| F-004 | Low | VMware, VirtualBox and ZeroTier interfaces are not left out | `crates/frt-net/src/announce.rs:235` |
| F-005 | Low | Replugging a cable with unchanged addresses goes unnoticed | `crates/frt-net/src/announce.rs:533` |
| F-006 | Low | announce.sh breaks with an absolute CARGO_TARGET_DIR | `tests/net/announce.sh:12` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net+glue+frt-sync+tests-net` | `crates/frt-net/Cargo.toml` (19)<br>`crates/frt-net/examples/announce.rs` (127)<br>`crates/frt-net/src/announce.rs` (552)<br>`crates/frt-net/src/announce_tests.rs` (213)<br>`crates/frt-net/src/lib.rs` (6)<br>`Cargo.toml` (1)<br>`crates/frt-sync/src/crypto.rs` (1)<br>`tests/net/announce.sh` (135) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (13) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/sync_y3_plan.md` (13)<br>`plans/sync_y3_results.md` (56)<br>`specs/frt_sync.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "9. E — iroh", as of 310e328^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **First: announcements.** Two programs in two network namespaces, with the settings of [D7]. If they do not find each other, or not with a longer interval, we write this small part ourselves: one signed UDP packet to a multicast address. Decide that before anything else is built on it. | `sub:frt-net+glue+frt-sync+tests-net` | Met | — | Own signed packet: `crates/frt-net/src/announce.rs:61-102`. Namespace test: `tests/net/announce.sh:58-125`. Decision recorded in `plans/sync_y3_results.md`, "E, step 1" |
| R-02 | `node.rs`: `presets::Minimal`, `RelayMode::Disabled`, own `ALPN` (`frt/sync/1`), own service name, no `portmapper`, no report about the network, no proxy from the environment. | `sub:frt-net+glue+frt-sync+tests-net` | Missing | — | No `node.rs`. iroh is only a dev-dependency (`crates/frt-net/Cargo.toml`). Dropping "own service name" from the plan is legitimate, because the mDNS package is not used |
| R-03 | **Only one function creates the endpoint.** A test checks its settings, and that `presets::N0` and the name `iroh.link` do not occur in our code. Another checks the enabled features with `cargo tree`. | `sub:frt-net+glue+frt-sync+tests-net` | Missing | — | - |
| R-04 | Announcements: every 1 s for the first 30 s after a start or a change of network, then every 30 s. | `sub:frt-net+glue+frt-sync+tests-net` | Partial | F-002, F-005 | Pauses are right: `crates/frt-net/src/announce.rs:112-135`. "Change of network" is both too broad and too narrow |
| R-05 | Addresses of the own contact: those of the interfaces, without Docker and other virtual ones, plus one that the user has entered. A new `Contact` only after they were stable for 5 s. | `sub:frt-net+glue+frt-sync+tests-net` | Missing | F-004 | Only the interface filter exists: `crates/frt-net/src/announce.rs:235-252` |
| R-06 | Streams as in [D4]: length, then the message. A length above `MAX_MESSAGE_BYTES` ends the connection before memory is reserved. | `sub:frt-net+glue+frt-sync+tests-net` | Missing | — | - |
| R-07 | Exit check: Two endpoints exchange 10,000 messages of 100 bytes to 4.5 MB while connections break at random. Each arrives complete and in order, or not at all. After killing one side, the other notices within 15 s. A partner that reads nothing costs at most its 4 MB. | `sub:frt-net+glue+frt-sync+tests-net` | Missing | — | - |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 310e328^:plans/sync_y3_plan.md`) | `sub:frt-net+glue+frt-sync+tests-net` | Partial | F-001, F-005 | The results say plainly that the rest of phase E is open. Two sentences claim too much: "One socket for each network, found again after each change" (F-001) and "A change of network is noticed without it" (F-005) |

## 4. Canonical findings

### F-001 · Medium · Recreated interface keeps a dead IPv4 socket forever

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `bug` / `sub:frt-net+glue+frt-sync+tests-net` / R-04
- **Location:** `crates/frt-net/src/announce.rs:158`

**Issue.** `Network::V4` is identified by name, address and prefix, without the interface index (`V6` has it). A VLAN, bridge or USB adapter is deleted and recreated with the same name and address before the next look. That happens if a script does it within the monitor's 250 ms debounce, or within 30 s if `Monitor::new()` failed. The old socket is kept, but its multicast membership and `IP_MULTICAST_IF` belong to the old index. It receives nothing, and sending fails. `Failed` is reported once and the socket is never opened again. IPv4 discovery there stays dead until the address is missing at some look, or the service restarts.

**Evidence.** Recreation → `restart` (535) → `networks()` returns an equal `V4` → `retain` keeps it (446) → `socket.is_some()` → `continue` (448-453) → `send_to` error only calls `report` (484), `socket` stays `Some`.

All places: crates/frt-net/src/announce.rs:158-162, 446-453, 482-485

**Fix.** Add the interface index to `Network::V4`. Also set `open.socket = None` after a send error, so that the next look opens it again.

**Test.** In a namespace, delete and recreate a veth with the same name and address in one `ip -batch`. The peer must be found again within 3 s.

**At HEAD.** Still present (crates/frt-net/src/announce.rs:158-162, 447-454)

**Checked.** `Network::V4` has no index (announce.rs:158), and an entry with a socket is never opened again (announce.rs:448). How the kernel treats the old membership was not tried.

### F-002 · Medium · Unrelated interface changes restart 30 seconds of asking

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `perf` / `sub:frt-net+glue+frt-sync+tests-net` / R-04
- **Location:** `crates/frt-net/src/announce.rs:494`

**Issue.** Every new `State` of netwatch restarts asking in all networks, without checking whether `networks()` changed. `State` equality covers all interfaces, including those that `is_virtual` ignores. Each container start adds a `veth` with a link-local address, so it counts as a change. A computer that starts a container at least every 30 s never becomes quiet. Every known device in the LAN answers each question, so all of them also send once per second, including laptops on battery.

**Evidence.** Netwatch 0.20.3 `src/netmon/linux.rs:95-105` (new address → `Change`) → `src/netmon/actor.rs:145-151` (state differs → set) → `changes.updated()` (496) → `restart` (501) → packets with `ask` → peers run `pace.asked` (522-524).

All places: crates/frt-net/src/announce.rs:494-501, 535-540

**Fix.** Compare the filtered set of networks, plus index and flags of those interfaces, with the previous one. Restart only if it differs.

**Test.** After the first 30 s, add and remove a `veth` every 5 s in the namespace. At most 2 packets per network may appear in 30 s.

**At HEAD.** Still present (crates/frt-net/src/announce.rs:495-502, 536)

### F-003 · Medium · One shared signature budget lets others hide real devices

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `security` / `sub:frt-net+glue+frt-sync+tests-net` / —
- **Location:** `crates/frt-net/src/announce.rs:46`

**Issue.** One budget of 100 checks per second serves all keys and all networks, and it is spent before the signature is known to be valid.
(1) Somebody in a café copies a known key from any announcement and sends 100 packets per second with a wrong signature, about 11 KB/s. Real announcements are then mostly dropped, also those from a trusted cable network on the same computer.
(2) Without an attacker: the design aims at 1,000 devices per space (`specs/frt_sync.md:111`). With more than 100 known devices in one LAN, one question makes all of them answer within about 100 ms. `sent` adds no random delay (125-128), so they stay in step every 30 s, and largely the same ones fall outside the first 100.

**Evidence.** `packets.recv` → `known.contains` → `contains` → `checks.allow` spends the budget (517) → `is_signed` fails (518) → the next real packet gets `allow == false`.

All places: crates/frt-net/src/announce.rs:46, 143-152, 515-521

**Fix.** Give each network, and each key within it, its own small budget. Skip checks for a key and address that were verified recently. Add a random part to `RARELY`.

**Test.** Send 1,000 forged packets per second with key A over one socket. Device B must still be reported within 3 s.

**At HEAD.** Still present (crates/frt-net/src/announce.rs:46, 143-152, 516-522)

### F-004 · Low · VMware, VirtualBox and ZeroTier interfaces are not left out

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `bug` / `sub:frt-net+glue+frt-sync+tests-net` / R-05
- **Location:** `crates/frt-net/src/announce.rs:235`

**Issue.** The comment promises to leave out virtual machines and tunnels. `vmnet8` does not match `vnet`, and `vboxnet0`, `zt...` and `incusbr0` match nothing. The device announces its constant key there. ZeroTier carries multicast to remote members, so the key leaves the local network. The results tell step 5 to reuse this list, so such addresses would also enter the own contact.

**Evidence.** `networks` (266) → `is_virtual("vmnet8") == false` → `Network::V4` → `open` → `send_to`.

All places: crates/frt-net/src/announce.rs:235-252

**Fix.** Add these prefixes, or recognize virtual interfaces by a missing `/sys/class/net/<name>/device`, with exceptions for bridges, bonds and VLANs.

**Test.** A table test for `is_virtual` with these names and with `eth0`, `wlp2s0`, `enp3s0`, `br0`.

**At HEAD.** Still present (crates/frt-net/src/announce.rs:235), and crates/frt-net/src/addresses.rs:35 now uses the list for the own contact

### F-005 · Low · Replugging a cable with unchanged addresses goes unnoticed

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `bug` / `sub:frt-net+glue+frt-sync+tests-net` / R-04
- **Location:** `crates/frt-net/src/announce.rs:533`

**Issue.** The comment says that networks which look the same are asked again "because a cable can lead somewhere else now". netwatch subscribes only to address, route and rule messages, not to link messages. With a static address and a quick replug, only the carrier changes, so `restart` never runs. The device stays at one packet per 30 s without asking, and finding others takes up to 30 s instead of about 1 s.

**Evidence.** Netwatch 0.20.3 `src/netmon/linux.rs:62-67` (no link group) → no `Change` → `changes.updated()` stays pending. The case "moved" sets the interface down (`tests/net/announce.sh:92-93`), which removes routes and so hides this.

All places: crates/frt-net/src/announce.rs:533-540

**Fix.** Also listen for link messages, or call `restart` when the carrier returns.

**Test.** Move `b1` from `switch1` to `switch2` in the switch namespace, with the carrier off and on in between, without touching `eth1` in "b".

**At HEAD.** Still present (crates/frt-net/src/announce.rs:534-541)

### F-006 · Low · announce.sh breaks with an absolute CARGO_TARGET_DIR

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `test-gap` / `sub:frt-net+glue+frt-sync+tests-net` / R-01
- **Location:** `tests/net/announce.sh:12`

**Issue.** `$PWD/${CARGO_TARGET_DIR:-target}` turns `/var/cache/target` into `$PWD//var/cache/target`. With `sudo -E`, the script says "build it first" although the program is built.

**Evidence.** Line 12 → `[ -x "$program" ]` fails (13) → exit 2.

**Fix.** Prefix `$PWD` only if the value is relative.

**Test.** Run it once with an absolute directory.

**At HEAD.** Still present (tests/net/announce.sh:12)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-net+glue+frt-sync+tests-net`: F-001 (Recreated interface keeps a dead IPv4 socket forever); F-004 (VMware, VirtualBox and ZeroTier interfaces are not left out); F-005 (Replugging a cable with unchanged addresses goes unnoticed)
- `dom:concurrency-perf`: F-002 (Unrelated interface changes restart 30 seconds of asking)
- `dom:security`: F-003 (One shared signature budget lets others hide real devices)
- `dom:testing`: F-006 (announce.sh breaks with an absolute CARGO_TARGET_DIR)

## 6. High-leverage tests to add

1. A test of `run` with injected interface states: same name and address with a new index, only a `veth` added, only flags changed. Check which sockets are reopened and whether asking restarts. `networks()` has no test for its filters (virtual, tentative, loopback).
2. Forged and valid packets mixed over two networks: every valid device is reported within a bound.
3. 300 simulated `Pace` instances with one asker: no device may be missed in several rounds in a row.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The "Never" results for `iroh-mdns-address-lookup` 0.6.1. The repository has no program or script that repeats them; `tests/net/announce.sh` tests only our own packet.
- Kernel behaviour behind A (membership tied to the old index) and E (no address or route message on a carrier change). This is from my knowledge of Linux, not run.
- Packet counts, times and test results in the results document. Nothing was run.
- Whether a full send buffer on one interface can stall all networks. `send_to(...).await` runs inside the shared loop (482), but I found no realistic trigger.
