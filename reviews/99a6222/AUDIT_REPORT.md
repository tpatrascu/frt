# Audit of `99a6222` · broker: a running store gets a new channel if the service has lost it

Commit of 2027-01-01, range `99a6222^..99a6222`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

If the sync service has lost the channel to a store that still runs, it now gets another one, at most once a second. I followed the whole way through the broker, the store and the service: there is no endless loop, and each request gets an answer. One harmless case remains, in which a healthy channel is replaced (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | A question that crosses with a new channel replaces a healthy one | `crates/frt-broker/src/serve/sync.rs:449` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:broker-sync` | `crates/frt-broker/src/serve/sync.rs` (100), `src/bin/frt-hostile-sync.rs` (18), `tests/sync.rs` (38) | R-01 to R-04 |
| `sub:docs` | `plans/known_issues.md` (2), `tests/planted/mistakes.py` (2) | R-05 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A running store gets a new channel if the service has lost it | `sub:broker-sync` | Met | — | `crates/frt-broker/src/serve/sync.rs:468`, and the test at `tests/sync.rs:760` |
| R-02 | The next one comes a second after the last one at the earliest | `sub:broker-sync` | Met | F-001 | `serve/sync.rs:447-449`, `:207` |
| R-03 | If there cannot be one, the service hears that | `sub:broker-sync` | Met | — | `attach_sync` sends `Unavailable` if the service was waiting (`serve/sync.rs:231`) |
| R-04 | A service that was taken over cannot use this to fill the memory | `sub:broker-sync` | Met | — | both `needed` and `lost` have one entry for each database that exists |
| R-05 | The test that failed once is in the known issues | `sub:docs` | Met | — | `plans/known_issues.md:7` |

## 4. Canonical findings

### F-001 · Low · A question that crosses with a new channel replaces a healthy one

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:broker-sync` / R-02
- **Location:** `crates/frt-broker/src/serve/sync.rs:449`

**Issue.** The broker takes each `Need` as a sign that the last channel is lost. But the service can have sent it before it got the channel:

1. An app starts its store. At the same moment, the service wants to reach the same database and sends `Need`.
2. The broker has just sent `Attach`, so the store runs and has a channel. Now `Need` arrives, less than a second later, and the database goes into `lost`.
3. After one second, `service_needs` makes another channel. The store closes the one that works (`store_host.rs:521`), and the service begins again with all partners of this database.

It happens once for each time that they cross, and nothing is lost.

**Evidence.** `sync_says` compares only the number of the run and the time (`serve/sync.rs:445-451`). Nothing says whether the service already knew of the channel when it asked. Before this commit, the same `Need` had no effect, because `attach_sync` returned early.

**Fix.** The service answers each `Attach` (`crates/frt-net/src/service.rs:201`). Everything that arrives before this answer is from before the channel. So remember in `attached` whether the answer is there, and ignore a `Need` until then.

**Test.** With `--loses-channels`, send `Need` before the answer to `Attach`, keep the channel, and expect that the count in `attached` stays at 1 for three seconds.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:broker-sync`: F-001 (A question that crosses with a new channel replaces a healthy one)

## 6. High-leverage tests to add

1. The crossing of F-001.
2. A store that ends while its database is in `lost`, and one whose database is deleted then. Both are handled in the code (`serve/sync.rs:551`, `:561`), but no test does it.

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator, because it is small. If the broker ignores the question instead of remembering it, `a_running_store_gets_another_channel_if_the_service_has_lost_it` fails. With a pause of 50 ms instead of a second, it fails as well (both tried with the code of `9de6646` in a copy).

The way of a replaced channel was followed in `links.rs` and `service.rs`: the old talk ends like a crash, the next `Need` waits at least ten seconds, and a new channel clears what was owed. So the two sides cannot replace channels in turn.

**Not verified:**

- How often a question and a channel really cross. It was followed in the code, not seen in a run.
- The cause of the one failure of `services_that_are_killed_lose_nothing`, which the commit leaves open as well.
