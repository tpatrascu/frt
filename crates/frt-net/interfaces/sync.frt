// What the sync service says to the broker and to the stores.
//
// The service faces the network, so nobody trusts it: it can lose, repeat and make up messages, but
// a store checks every signature. It gets no keys except its own, and can send no handles. Bytes
// that others have signed are as in frt-sync, and pass through it unchanged.

// The service answers the broker.
interface SyncControl @1 {
    // The first call begins to use the network. `entered` is an address that the user knows, for
    // example the one of the router. It is an IP address with a port.
    Configure(announce: bool, entered: text?) -> Ok | Refused(reason: text)
    // The store of this database is open. The other end of `channel` is in the store, which answers
    // `SpaceSync` there. A channel for the same database that is still open belongs to a store that
    // has ended.
    Attach(database: bytes32, channel: handle<channel>)
    // The answer to `Need` if the store does not start.
    Unavailable(database: bytes32)

    // Somebody has something for this database, but its store does not run.
    event Need(database: bytes32)
    // How others can reach this computer from now on.
    event Addresses(addresses: [text])
    // Something does not work at the moment. The service tries it again.
    event Failed(reason: text)
}

// What a store says. Everything that can be long comes in parts.
union Out {
    // What follows is about this space, up to `SpaceEnds`. It replaces everything that was said about
    // it before. `invited_until` is in Unix seconds.
    SpaceBegins(space: u64, invited_until: u64?),
    // All that a partner may use to name the space.
    Tags(tags: [bytes32]),
    // Where the other devices are: a `Contact` for each.
    Partners(contacts: [bytes]),
    // It is no longer a member. If it comes, it gets this `WireMessage` and nothing else.
    Removed(device: bytes32, connection: bytes32?, notice: bytes),
    SpaceEnds,
    // Send a `WireMessage` to a device. With `last`, it is complete.
    Part(space: u64, to: bytes32, bytes: bytes, last: bool),
    // The store is about to end. This is a part of its last signed `Have` of a space.
    Have(space: u64, bytes: bytes, last: bool),
}

// A store answers the service.
interface SpaceSync @1 {
    // Begins with all spaces. The stream ends when the store ends in order. If the channel closes
    // without that, the store has crashed. There is only one such call in a channel.
    Follow() -> stream Out
    // How this computer can be reached.
    SetReachable(connection: bytes32, addresses: [text])
    // A device can be reached now, or cannot anymore.
    Reached(device: bytes32)
    Lost(device: bytes32)
    // A part of a `WireMessage`. Only the answer to the last part counts. After Busy, all of it
    // comes again later.
    Deliver(bytes: bytes, last: bool) -> Ok | Busy | Refused
}
