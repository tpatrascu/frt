// Package archive index wire format for `frt-package`.
// Compiled by `frt-ipc-gen` via `crates/frt-package/build.rs`.

record Entry {
    path: text,
    size: u64,
    hash: bytes32,
}

record PackageIndex {
    format: u16,
    publisher: bytes32,
    entries: [Entry],
}
