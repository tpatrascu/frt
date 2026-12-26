// Minimal B1 IPC interfaces for Broker, StoreControl, and Database.
// Compiled by `frt-ipc-gen` via `crates/frt-broker/build.rs`.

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

interface Broker @1 {
    RequestDatabase(name: text) -> Granted(channel: handle<channel>) | Denied
}

interface StoreControl @1 {
    AddApp(app_id: u64, channel: handle<channel>) -> Ok | Denied
}

interface Database @1 {
    Query(query_id: u32, params: [DbValue]) -> Rows(DbQueryReply) | Denied | Failed(reason: text)
    Submit(session: u64, seq: u64, steps: [DbBatchStep]) -> Committed(version: u64) | Conflict | Rejected(reason: text) | Denied
}
