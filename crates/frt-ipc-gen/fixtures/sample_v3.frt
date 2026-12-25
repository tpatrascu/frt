// Version 3 of the evolving Sample interface test suite.
// Adds another defaulted field, another union case, a handle-bearing method & event, and an inline sum.

record SampleItem {
    id: u64,
    name: text,
    priority: u32 = 10 @since 2,
    note: text? @since 2,
    active: bool = true @since 3,
}

union SampleChoice {
    Empty,
    Number(i64),
    Label(tag: text, weight: u32 = 1 @since 3) @since 2,
    Hash(bytes32) @since 3,
}

interface Sample @3 {
    Echo(item: SampleItem, choice: SampleChoice) -> SampleItem
    ListItems(limit: u32, prefix: text = "" @since 2) -> stream SampleItem
    Ping(seq: u64) -> u64 @since 2
    Attach(id: u64, region: handle<region>?) -> Accepted(size: u64) | Denied @since 3

    event Updated() @coalesce
    event Notice(code: u32, detail: text?) @since 2
    event RegionReady(id: u32, handle: handle<region>, size: u64) @since 3
}
