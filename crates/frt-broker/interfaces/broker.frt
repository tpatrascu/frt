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
}

record AppRecord {
    id: u64,
    publisher: bytes32,
    name: text,
    installed: InstalledApp?,
    removed: bool,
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

interface Broker @2 {
    RequestDatabase(name: text) -> Granted(channel: handle<channel>) | Denied

    event Revoked(grant: u64) @since 2
}

interface StoreControl @1 {
    AddApp(app_id: u64, channel: handle<channel>) -> Ok | Denied
}

interface Database @1 {
    Query(query_id: u32, params: [DbValue]) -> Rows(DbQueryReply) | Denied | Failed(reason: text)
    Submit(session: u64, seq: u64, steps: [DbBatchStep]) -> Committed(version: u64) | Conflict | Rejected(reason: text) | Denied
}
