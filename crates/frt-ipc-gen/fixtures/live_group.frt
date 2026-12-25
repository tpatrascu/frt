// Mirror of the LiveGroup and Viewer interfaces from specs/frt_design_v1.md and specs/frt_ipc.md.

type LiveId = u32
type BatchId = u64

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
    Text(text),
}

union PartKind {
    Snapshot,
    Delta,
    Reset,
}

record BundlePart {
    live_id: LiveId,
    batch_id: BatchId,
    kind: PartKind,
    batch: BatchDesc,
}

record Bundle {
    version: u64,
    parts: [BundlePart],
}

interface LiveGroup @1 {
    Add(query_id: u32, params: [Value]) -> LiveId
    Pause(live_id: LiveId)
    Remove(live_id: LiveId)
    Take(released: [BatchId]) -> Bundle

    event Region(id: u32, handle: handle<region>, size: u64)
    event Changed() @coalesce
}
