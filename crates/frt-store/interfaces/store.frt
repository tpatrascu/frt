// What an app can do with a database of the store.
//
// Each database has two channels, which belong together. `Database` is for single queries and
// changes, `LiveGroup` for the queries that the app follows. Rows never come in a message, but in
// regions of shared memory that the app can only read. Each channel has regions of its own.

type LiveId = u32
// Counted for each channel. Zero is no batch.
type BatchId = u64

union Value {
    Null,
    Bool(bool),
    Int32(i32),
    Int64(i64),
    UInt64(u64),
    Float32(f32),
    Float64(f64),
    Timestamp(i64),
    Text(text),
    Bytes(bytes),
}

// Why a call failed. There is no text, so nothing hidden can be named. A call whose reply has no
// place for it fails with the error of the transport that has the same name.
union Answer {
    Denied,
    NotFound,
    Invalid,
    Busy,
    Conflict,
    TooLarge,
    Timeout,
    Revoked,
    Closed,
    Internal,
}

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

// The columns are those of the query, in its order. Without rows, there are no columns either.
record BatchDesc {
    schema_id: u32,
    rows: u64,
    // How often each row was added, or removed if it is negative. Without them, each is there once.
    weights: BufferRef?,
    columns: [ColumnDesc],
}

// ---------------------------------------------------------------------------------------------
// Single queries and changes
// ---------------------------------------------------------------------------------------------

record QueryRows {
    // The commit whose rows the query shows, the same in each item.
    version: u64,
    id: BatchId,
    batch: BatchDesc,
}

union Op {
    Insert,
    Update,
    Delete,
}

record Field {
    column: text,
    value: Value,
}

record Amount {
    column: text,
    by: i64,
}

record RowStep {
    table: text,
    op: Op,
    // In the order of the key. The first one is the space.
    key: [Value],
    set: [Field],
    add: [Amount],
    // What the row must have before the step.
    expect: [Field],
}

union BatchStep {
    Row(RowStep),
    // A registered statement.
    Sql(statement: u32, params: [Value]),
}

// Steps are counted from zero, as in the batch.
union ConflictKind {
    Missing(step: u32),
    Exists(step: u32),
    NotExpected(step: u32, column: text),
    Taken(columns: [text]),
}

record CurrentRow {
    table: text,
    key: [Value],
    // Absent if there is no such row, or the app may not see it.
    row: [Value]?,
}

record Conflict {
    kind: ConflictKind,
    // Empty if they do not fit into a message.
    rows: [CurrentRow],
}

union Reject {
    Denied,
    Empty,
    UnknownTable(step: u32),
    UnknownColumn(step: u32, column: text),
    WrongForm(step: u32),
    HiddenColumns(step: u32),
    DeletesOwnRow(step: u32),
    OtherSpace(step: u32),
    WrongType(step: u32, column: text),
    TooLong(step: u32, column: text),
    NullNotAllowed(step: u32, column: text),
    AddToNull(step: u32, column: text),
    AddOverflow(step: u32, column: text),
    TooLarge,
    Timeout,
    Full,
    SpaceStopped,
    Forgotten,
}

record ChangedRow {
    table: text,
    key: [Value],
    old: [Value]?,
    new: [Value]?,
}

interface Database @1 {
    // At least one item, also without rows. All queries of a channel together have 16 MiB of regions.
    // If they are full, a query waits until the app releases something, and fails with `Timeout` if
    // that takes too long.
    Query(query: u32, params: [Value]) -> stream QueryRows
    // Batches of queries that the app no longer uses.
    Release(batches: [BatchId])
    // If the channel closes before the reply, nobody knows whether the batch was saved. The app
    // sends it again with the same session and number, and it is saved only once. `change` is its
    // number among the own changes of the space, or missing if there was nothing to change.
    Submit(session: u64, number: u64, steps: [BatchStep]) -> Committed(version: u64, change: u64?) | Conflict(Conflict) | Rejected(Reject) | Refused(Answer)
    // What a batch would do now.
    Preview(steps: [BatchStep]) -> Changes(rows: [ChangedRow]) | Conflict(Conflict) | Rejected(Reject) | Refused(Answer)

    event Region(id: u32, handle: handle<region>, size: u64)
    // The store no longer uses it. Rows that the app still has stay valid.
    event RegionGone(id: u32)
}

// ---------------------------------------------------------------------------------------------
// Live queries
// ---------------------------------------------------------------------------------------------

union PartKind {
    // All rows, or the first of them. They replace everything that the app has of this query.
    Snapshot,
    // More rows of the same snapshot.
    More,
    // What has changed since then.
    Delta,
    // The query is over. Its last rows stay valid for the version of the last bundle.
    Ended(Answer),
}

record Part {
    live: LiveId,
    kind: PartKind,
    // Zero if there are no rows.
    id: BatchId,
    batch: BatchDesc,
}

record Bundle {
    version: u64,
    parts: [Part],
    // The rest did not fit into the message. The app takes it with the next call, and then applies
    // all parts together.
    more: bool,
}

// Exists as long as its channel, but not longer than the one of the `Database`.
interface LiveGroup @1 {
    Add(query: u32, params: [Value]) -> Added(live: LiveId) | Refused(Answer)
    // The old rows count until the bundle with the new ones.
    Change(live: LiveId, params: [Value]) -> Ok | Refused(Answer)
    Remove(live: LiveId)
    // Everything that has changed since the last bundle. Only one call at a time. The others get
    // `Busy`, and nothing is released. The app must not cancel it, because the bundle would be lost.
    Take(released: [BatchId]) -> Bundle

    event Region(id: u32, handle: handle<region>, size: u64)
    // The store no longer uses it. Rows that the app still has stay valid.
    event RegionGone(id: u32)
    // There is something to take. Not sent again before that.
    event Changed() @coalesce
}
