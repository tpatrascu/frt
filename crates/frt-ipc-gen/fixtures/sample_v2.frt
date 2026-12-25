// Version 2 of the evolving Sample interface test suite.
// Adds defaulted field, optional field, new union case, new method, and new event.

record SampleItem {
    id: u64,
    name: text,
    priority: u32 = 10 @since 2,
    note: text? @since 2,
}

union SampleChoice {
    Empty,
    Number(i64),
    Label(tag: text) @since 2,
}

interface Sample @2 {
    Echo(item: SampleItem, choice: SampleChoice) -> SampleItem
    ListItems(limit: u32, prefix: text = "" @since 2) -> stream SampleItem
    Ping(seq: u64) -> u64 @since 2

    event Updated() @coalesce
    event Notice(code: u32, detail: text?) @since 2
}
