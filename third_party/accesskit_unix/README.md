# Changed for FRT

This is `accesskit_unix` 0.24.2, which opens no connection anymore. The UI service of FRT runs in a
sandbox without `connect`, so the broker gives it one that is open already.

- `connect(stream, user, name)` begins to show all adapters on this connection, and `disconnect()` ends that.
- It neither talks to the session bus nor reads `org.a11y.Status` or `AT_SPI_BUS_ADDRESS`. Whoever has the
  connection knows when there is a screen reader.
- If something fails, the adapters become inactive instead of the thread ending.
- Elements that come together do not each count their siblings: a list with 10,000 rows took more than a
  minute in a debug build.
- The support for tokio is gone, because it cannot be used that way.

The changes are in `Cargo.toml`, `lib.rs`, `context.rs`, `atspi/bus.rs`, `atspi/interfaces/cache.rs` and the messages in
`adapter.rs`. `executor.rs` and `util.rs` have only lost what belonged to tokio.

---

# AccessKit Unix adapter

This is the Unix adapter for [AccessKit](https://accesskit.dev/). It exposes an AccessKit accessibility tree through the AT-SPI protocol.

## Compatibility with async runtimes

While this crate's API is purely blocking, it internally spawns asynchronous tasks on an executor.
Here it always has an executor of its own.
