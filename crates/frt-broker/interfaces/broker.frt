// FRT broker IPC interfaces and persistent state wire schema.
// Compiled by `frt-ipc-gen` via `crates/frt-broker/build.rs`.
//
// Wire nesting depth of `BrokerState` is at most 7 (<= MAX_DEPTH = 8):
//   BrokerState (1) -> grants list (2) -> GrantRecord (3) -> GrantChoices (4)
//   -> explicit_tables list (5) -> StoredTableGrant (6) -> read/insert/update/condition (7).

// ============================================================================
// Persistent broker state (`~/.local/share/frt/broker/state`)
// ============================================================================

record PublisherRecord {
    key: bytes32,
    first_seen_unix_secs: u64,
}

record InstalledApp {
    package_hash: bytes32,
    version: u64,
    allow_jit: bool,
    allow_background: bool,
}
// Chosen by the user. Memory is in bytes. The weight is the share of the processor.
record AppLimits {
    memory: u64,
    threads: u32,
    weight: u32,
}

record AppRecord {
    id: u64,
    publisher: bytes32,
    name: text,
    installed: InstalledApp?,
    removed: bool,
    limits: AppLimits?,
}

record DatabaseRecord {
    id: bytes32,
    defining_app: u64,
    name: text,
    device_key: bytes32,
    schema_hash: bytes32,
}

union GrantObject {
    Database(bytes32),
}

union GrantSource {
    Install,
    Prompt,
    Picked,
    PassedOnBy(u64),
}

union GrantUntil {
    Revoked,
    Date(u64),
    AppCloses,
    Once,
}

record StoredTableGrant {
    table: text,
    read: [text],
    insert: [text],
    update: [text],
    delete: bool,
    condition: text?,
}

record GrantChoices {
    spaces: [u64]?,
    accepted_optional: [text],
    explicit_tables: [StoredTableGrant],
    passed_on_name: text?,
}

record GrantRecord {
    id: u64,
    holder: u64,
    object: GrantObject,
    from: GrantSource,
    until: GrantUntil,
    choices: GrantChoices,
}

record BrokerState {
    generation: u64,
    next_app_id: u64,
    next_grant_id: u64,
    publishers: [PublisherRecord],
    apps: [AppRecord],
    databases: [DatabaseRecord],
    grants: [GrantRecord],
    layout: bytes,
}

// ============================================================================
// Runtime IPC interfaces (`Broker @2`, `StoreControl @1`, `Database @1`)
// ============================================================================

union DbValue {
    Null,
    Bool(bool),
    Int64(i64),
    UInt64(u64),
    Text(text),
    Int32(i32),
    Float32(f32),
    Float64(f64),
    Timestamp(i64),
    Bytes(bytes),
}

record DbRow {
    values: [DbValue],
}

record DbQueryReply {
    version: u64,
    rows: [DbRow],
}

record DbField {
    column: text,
    value: DbValue,
}

record DbRowStep {
    table: text,
    op: u8,
    key: [DbValue],
    set: [DbField],
}

union DbBatchStep {
    Row(DbRowStep),
    Sql(statement: u32, params: [DbValue]),
}

interface Broker @1 {
    // Unavailable: the app has the right, but its store does not start now. It can ask again.
    RequestDatabase(name: text) -> Granted(channel: handle<channel>) | Denied | Unavailable
    // The app has saved what Suspend or Stop with this number asked for. The broker freezes or ends
    // it at once instead of at the deadline. An old number changes nothing.
    Ready(number: u64)

    event Revoked(grant: u64)
    // Nobody sees the app any more. It is frozen at the deadline, whether it is ready or not.
    event Suspend(number: u64, deadline_ms: u32)
    // The app is visible again. It may or may not have been frozen since Suspend.
    event Resume()
    // The app ends at the deadline. It can also end by itself before.
    event Stop(number: u64, deadline_ms: u32)
}

record StoreGrant {
    spaces: [u64]?,
    tables: [StoredTableGrant],
    query_ms: u64,
    query_memory_bytes: u64,
    indexes: u32,
}

record AppGrant {
    app_id: u64,
    grant: StoreGrant,
}

// db_names lists the local database names declared in the manifest.
// An unscoped queries.sql is valid only for a single declared database.
interface StoreControl @1 {
    // A store that must be opened again does not answer AddApp. When its channel closes, the broker
    // asks the next store.
    AddApp(app_id: u64, grant_id: u64, number: u64, channel: handle<channel>) -> Ok | Denied
    Check(schema: handle<file>, queries: handle<file>?, db_name: text, db_names: [text], grant: StoreGrant) -> Ok | Refused(reason: text)
    Open(schema: handle<file>, device_key: bytes32) -> Ok | Refused(reason: text)
    CreateSpace(space: u64) -> Ok | Refused(reason: text)
    // Local role numbers match the store. Reader = 0, Writer = 1, Owner = 2, absent removes.
    SetRole(space: u64, role: u8?) -> Ok | Refused(reason: text)
    Apps() -> Installed(apps: [AppGrant]) | Refused(reason: text)
    Install(app_id: u64, grant: StoreGrant, queries: handle<file>?, db_name: text, db_names: [text]) -> Ok | Refused(reason: text)
    ChangeGrant(app_id: u64, grant: StoreGrant) -> Ok | Refused(reason: text)
    OpenApp(app_id: u64, queries: handle<file>?, db_name: text, db_names: [text]) -> Ok | Refused(reason: text)
    Remove(app_id: u64) -> Removed(channels: u32) | Refused(reason: text)

    event ChannelClosed(number: u64)
}

interface Database @1 {
    Query(query_id: u32, params: [DbValue]) -> Rows(DbQueryReply) | Denied | Failed(reason: text) | Revoked
    Submit(session: u64, seq: u64, steps: [DbBatchStep]) -> Committed(version: u64) | Conflict | Rejected(reason: text) | Denied | Revoked
}
