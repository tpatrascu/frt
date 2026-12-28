// How a random run controls a store in another process. The store does what the host would do.

record Write {
    sql: text,
    // One after the other, as in the interface of the store.
    values: bytes,
}

interface Control @1 {
    Open(threads: u32, pause_ms: u64, lists_as_views: bool, rights: u32) -> Opened(database: handle<channel>, group: handle<channel>, known: [u32]) | Failed(text)
    // One transaction.
    Write(writes: [Write]) -> Ok | Failed(text)
    // From another app.
    Submit(number: u64) -> Ok | Failed(text)
    Views() -> Views(count: u32) | Failed(text)
    // Close the store, with everything that must be gone then.
    Close() -> Closed(races: u64, retries: u64) | Failed(text)
}
