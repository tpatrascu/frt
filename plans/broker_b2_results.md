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
