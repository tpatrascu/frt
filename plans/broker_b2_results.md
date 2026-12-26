# Broker B2 results

## Phase E — Store side

The package store starts with `--serve /db` and waits for `Open` before accessing the database. Only the B1 fixture opts into `--demo` or `--seed-demo`. The checker runs once with `--check`, the App profile, an AppBinary mount and FD 3. It has no database mount.

### Wire and package choices

- `Check`, `Install` and `OpenApp` take the manifest's local database names as `db_names` alongside the selected `db_name`. A checker that receives only the selected name cannot tell when a database directive is mandatory. The parser rejects undeclared scopes and validates the whole file before selecting a database.
- The V1 format follows [the Phase E example](broker_b2_plan.md#9-e--the-store-side). Directives start at column one outside SQL literals and block comments. Each database has separate gapless query and statement numbering from zero. The 1,000-query and 1,000-statement budgets cover the whole file.
- The store uses the supplied device key and local person 1. Role numbers follow the store encoding, with 0 for reader, 1 for writer and 2 for owner. An absent role removes the assignment.
- `Apps` reports grants persisted in the database even before `OpenApp`. Like other unary replies, the list must fit the 64 KiB IPC payload limit. An oversized reply returns the IPC error `TooLarge`.
- The optional `frt-app-schema/store` feature shares grant, DML and index validation with installation. The checker binds the combined space and row condition against the complete table, including hidden columns, and checks that the condition cannot fail on hidden rows. It binds queries and the store's DML rewrites against readable columns. The existing `FAIL_LATER` cases remain static refusals.

### Verification

The [comparison tests](../crates/frt-app-schema/tests/same_as_store.rs) cover all nine column types, defaults, narrowed grants and exact parameter use. The parser tests include 100,000 seeded inputs. The [host tests](../crates/frt-broker/tests/store_host.rs) exercise sandboxed checking, the four B1 queries, key and SQL changes, simultaneous app versions, grant narrowing, channel closure and persisted grants after a restart. A batched `AddApp` and `Remove` closed all three channels of the removed app while the other app could still query. A separate IPC test adds and closes a socket within one callback.

A broker test exposed a race when an app received the broker's Hello before the broker processed the app's Hello. A revocation in that interval could lose its notification. The broker now defers the event until it knows the negotiated version. A regression test forces that order and checks that version 2 receives the event and version 1 receives none.

Direct `strace -f -c` runs of the debug host used the same FD 3 protocol for checking, serving and reopening. The checker used `poll`, `recvmsg` and `sendto`, with no service loop, database I/O or thread naming. The store used the existing epoll, worker and file operations. Separate runs under the real App and Store profiles recorded zero refused calls. Neither sandbox allowlist changed.

## Phase F — Broker management

[Broker::open](../crates/frt-broker/src/install.rs) locks the home, runs the startup checks, expires stale grants and cleans the package directory. The management worker opens every known database and [reconciles persisted store rights](../crates/frt-broker/src/reconcile.rs) before returning a broker. The worker holds the home lock through shutdown. The fixed B1 configuration uses an in-memory grant table and starts no management worker.

### Installation and updates

- A successful `offer(path)` owns the verified staging tree. The page can read the manifest, publisher status, unavailable items, previous version, needs diff and suggested choices. Failed checks return errors. Declining or dropping the offer removes staging. Each offer belongs to one open broker and one state generation.
- `accept` checks changed choices again. For a new database it syncs a temporary `databases/schema.new` before reserving the identity, device key and schema hash in state. It publishes the schema as `0444` after that first write. Startup can finish an interrupted rename by verifying the temporary file against the reservation. The second write activates the installation and grants.
- `update` applies equal or narrower needs with one state write. Growth and new identities return an offer. Still-valid optional choices, spaces and grant lifetimes carry over. An update does not restore a revoked database grant. A change to a parent store grant retires grants derived from its old rights.
- The worker checks that the resulting installed grant list fits the unary `Apps` reply before committing. Otherwise the next startup could fail even though each individual grant fit in an `Install` call.

### Running apps and revocation

`start_app` returns a launch number for process status and diagnostics. Each broker connection keeps its own package hash and local database names. The store receives the stable app number. The loop retains live capabilities across updates and excludes any grant revoked while the worker was preparing a new snapshot.

The loop denies new requests immediately on revocation and rechecks every pending `AddApp`. The worker persists revocations, removes store rights and queues notifications for version 2 clients. A failed or unconfirmed `Remove` stops the affected store, with a five-second reply deadline. Removing an app stops all its launches and retains its databases and app number.

### Verification

The [broker integration tests](../crates/frt-broker/tests/b2.rs) use signed packages and real sandboxed processes. They exercise offer cleanup, identity and version checks, schema refusal, simultaneous launches across a narrowing update, grown needs, a second database, expiry, removal and reinstall. The repair test reproduces interrupted schema publication and mismatched grants on disk. Revoking the parent of a passed-on grant closed three parent channels and two recipient channels. Both apps observed their events and subsequent denials. Phase G's systematic crash injection and planted mistakes remain separate.

## Phase G — End-to-end tests and planted mistakes

All `frt-broker` and `frt-package` tests pass, every planted mistake is caught, and no scope or temporary home is left over. Two older `frt-ipc` tests fail now and then (see the end of this section). The tests found no error in the broker. Production code changed only by a step hook that nothing but the crash tests sets (`Broker::open_with_steps`).

### End-to-end tests

[tests/b2.rs](../crates/frt-broker/tests/b2.rs) covers items 1 to 7 and 9 of the [plan](broker_b2_plan.md#11-g--end-to-end-tests-and-planted-mistakes). The fixture app `frt-b1-app --script` runs one command per argument, so that each test can say what the installed app does.

- **Installing:** an owner app writes rows that the second app must not see. The B1 round trip then passes unchanged with a grant from a manifest.
- **Changed packages:** every byte, every shorter length and one appended byte of a small package. For a 1 MB package, every byte up to the end of the manifest and 4,096 random positions. After each refusal, `state` is byte for byte the same and `broker/`, `apps/` and `databases/` contain the same names.
- **Hostile packages:** each case checks the reason for the refusal, so that no case passes because of an unrelated error.
- **A store that does not answer:** the tests stop the real store with `SIGSTOP`. A request already on its way gets `Denied` after revoking. If the store never answers, the broker stops it after 5 s, which ends the channels.
- `AddApp` and `Remove` in one batch, `ECANCELED` and past timestamps were already covered in [store_host.rs](../crates/frt-broker/tests/store_host.rs) and [state_and_grants.rs](../crates/frt-broker/tests/state_and_grants.rs).

### Crash tests

In [tests/b2_crash.rs](../crates/frt-broker/tests/b2_crash.rs), a child process sends itself `SIGKILL` at each step of an operation: before and after the state is renamed, and after each folder change, process start and store command. The home is opened again at once, without waiting for the old processes.

The operations are installing, a narrower update, a grown update with a second database, reinstalling an existing `apps/<hash>`, removing, revoking, and a start that has to repair several leftovers. Another test kills the broker in the middle of unpacking `bin/app`. After each crash:

- the versions, grants and store rights together equal those from before the operation or those after it, never a mixture. Once an operation has happened at one step, it has happened at every later step,
- only files that the state names remain, and nothing that the dead broker started still runs,
- apps get exactly the databases they have grants for, and a second attempt at an unfinished operation succeeds.

`SIGKILL` does not lose the page cache. These tests therefore say nothing about a power failure.

### Planted mistakes

Each mistake was made in its own copy with its own `CARGO_TARGET_DIR`. The 18 mistakes became 25 variants, and all were caught.

| # | Mistake | Caught by, among others |
| --- | --- | --- |
| 1 | Any signature | `flip`, `hostile`, `hostile_packages_change_nothing` |
| 2 | No hash for `bin/app` | `flip`, `no_change_of_a_real_package_leaves_a_trace` |
| 3 | Bytes after the last entry | `flip`, `no_change_of_a_small_package_leaves_a_trace` |
| 4 | Other publisher in the manifest (both checks removed) | `flip`, `hostile_packages_change_nothing` |
| 5 | Equal version, lower version | `running_versions_keep_their_queries_and_lose_dropped_rights` |
| 6 | Same name under another key | `same_name_under_another_publisher_needs_its_own_consent` |
| 7 | `..` in a path | `path_rules_accept_valid_and_reject_hostile_paths` only. The list of allowed folders still refuses the package in the end-to-end test |
| 8 | Folder link, leaf link, no `O_EXCL` | `unpack` |
| 9 | Writable package folder | `unpack` (6 tests) |
| 10 | State written in place | all 7 step-by-step crash tests, `state_write_stopped_after_every_byte_count_leaves_old_state_loadable` |
| 11 | Passed-on grants survive | `revoking_ends_everything_derived_and_nothing_else`, the reference model |
| 12 | Channels left open, `AddApp` deferred | `live_versions_revoke_together_and_remove_closes_even_a_batched_channel` |
| 13 | Rights left in fdb | 18 tests in `b2`, `b2_crash` and `store_host` |
| 14 | Cached grant | `revoking_wins_over_a_store_that_answers_late_or_never`, `live_broker_loop_once_grant_and_inflight_add_app_revoke_race` |
| 15 | Late `AddApp` answer forwarded | the same two tests |
| 16 | No reconciling, no `OpenApp` after `ChangeGrant` | the crash tests, `recovers_reservation_and_repairs_store_grants_at_startup` |
| 17 | Any growth, changed `where` | `offers_preserve_choices_and_dropped_databases_lose_rights` |
| 18 | Expired grant not removed at loading, or honoured | the reference model. `a_date_ends_running_apps_and_counts_while_the_broker_is_down` finds the second one |

**The first run was not clean.** One of its two control copies failed five tests, because a store missed the 5 s deadline while another copy was being built on the same disk. The end-to-end homes now live in memory, except for one test that stays on the disk. The broker mistakes were then run again among three control copies with 0 findings each. The test on the disk, `signed_install_update_launch_and_revoke`, still missed the deadline once in that run, in the copy with an honoured expired grant (18). That failure does not count as a catch; four other tests caught the mistake. The mistakes in `frt-package` count from the first run, where the `frt-package` tests passed in both control copies.

**For phase H:** the same 5 s deadline applies to every store command, including `Open`. On a very busy disk, one slow sync can therefore stop a healthy store, or make `Broker::open` fail.

**Unreliable tests in `frt-ipc`:** two unit tests in [loop.rs](../crates/frt-ipc/src/loop.rs), which this phase did not change, sometimes fail when the whole test binary runs, more often under load. Both races are in the tests, and neither is fixed here.

- `handler_can_add_and_close_a_socket_before_returning` expects the peer to see the close at once. It arrived 10 µs to 3 ms late. The likely cause is that another test forks a child, which holds a copy of the socket until `exec`.
- `epoll_echo_stream_credit_cancel_timeout_coalesce_and_final_message_before_close` checks the wake flag as soon as it has the event, but the loop calls `on_wake` only after queuing the event.
