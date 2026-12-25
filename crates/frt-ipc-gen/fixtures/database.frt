// Mirror of the Database interface from specs/frt_ipc.md and specs/frt_design_v1.md.

type BufferId = u64

record BufferRef {
    region: u32,
    offset: u32,
    length: u32,
}

record ColumnDesc {
    kind: u16,
    null_count: u64,
    buffers: [BufferRef],
    children: [ColumnDesc],
}

record BatchDesc {
    schema_id: u32,
    rows: u64,
    weights: BufferRef?,
    columns: [ColumnDesc],
}

union Value {
    Null,
    Bool(bool),
    Int64(i64),
    UInt64(u64),
    Float64(f64),
    Text(text),
    Bytes(bytes),
}

record Row {
    values: [Value],
}

record ChangeStep {
    table: u16,
    op: u8,
    key: [Value],
    values: [Value],
}

record ChangeBatch {
    client_seq: u64,
    steps: [ChangeStep],
}

union Reason {
    Denied,
    Conflict,
    Invalid(text),
}

interface Database @2 {
    Query(query_id: u32, params: [Value]) -> stream BatchDesc
    Select(sql: text, params: [Value]) -> stream BatchDesc
    OpenGroup() -> handle<channel>
    Submit(change: ChangeBatch) -> Committed(version: u64) | Conflict([Row]) | Rejected(Reason)
    Preview(change: ChangeBatch) -> [Row] | Rejected(Reason)
    PutObject(buffer: BufferId) -> hash: bytes32 @since 2
}
