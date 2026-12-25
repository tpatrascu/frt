// Version 1 of the evolving Sample interface test suite.

record SampleItem {
    id: u64,
    name: text,
}

union SampleChoice {
    Empty,
    Number(i64),
}

interface Sample @1 {
    Echo(item: SampleItem, choice: SampleChoice) -> SampleItem
    ListItems(limit: u32) -> stream SampleItem

    event Updated() @coalesce
}
