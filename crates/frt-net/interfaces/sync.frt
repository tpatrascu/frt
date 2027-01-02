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
    // What decides how much energy the service may use: whether the computer runs on its battery, and
    // whether the user sees any app that uses a shared space.
    SetPower(battery: bool, visible: bool)
    // The answer to `Need` if the store does not start.
    Unavailable(database: bytes32)

    // Two devices of the same person meet for the first time, see `frt_sync::pairing`. There is one
    // talk at a time, and each of the first two calls ends the one before. The service passes on what
    // the brokers say, and can read only what comes before the digits.
    // Wait for somebody who knows the promise of the code that the user sees. The first one counts.
    PairWait(promise: bytes32)
    // Connect to the device with this code.
    PairWith(connection: bytes32, addresses: [text], promise: bytes32)
    PairSay(message: bytes)
    // What was said still arrives. No event comes anymore.
    PairEnd()

    // Somebody has something for this database, but its store does not run.
    event Need(database: bytes32)
    // How others can reach this computer from now on.
    event Addresses(addresses: [text])
    event PairReached(connection: bytes32)
    event PairHeard(message: bytes)
    // The connection has ended, or there was none.
    event PairLost()
    // What the user can know about the server of a space. `known`: the server knows the space.
    // `last_contact_ms` is Unix time, and `used_bytes` is what the space needs there.
    event Server(database: bytes32, space: u64, reachable: bool, known: bool, last_contact_ms: u64?, used_bytes: u64?)
    // Something does not work at the moment. The service tries it again.
    event Failed(reason: text)
}

// What a store says. Everything that can be long comes in parts.
union Out {
    // Comes first, before any space. The service forgets all others. With `last`, this is complete.
    Spaces(spaces: [u64], last: bool),
    // What follows is about this space, up to `SpaceEnds`. It replaces everything that was said about
    // it before. `invited_until` is in Unix seconds.
    SpaceBegins(space: u64, invited_until: u64?),
    // All that a partner may use to name the space.
    Tags(tags: [bytes32]),
    // Where the other devices are: a `Contact` for each.
    Partners(contacts: [bytes]),
    // It is no longer a member. If it comes, it gets this `WireMessage` and nothing else.
    Removed(device: bytes32, connection: bytes32?, notice: bytes),
    // Has invited this device, and may not know it yet. The addresses are from the invitation. With
    // `joined`, it has let this device in already.
    Host(device: bytes32, connection: bytes32, addresses: [text], joined: bool),
    SpaceEnds,
    // Nobody has to be connected because of this space anymore.
    SpaceGone(space: u64),
    // Send a `WireMessage` to a device. With `last`, it is complete.
    Part(space: u64, to: bytes32, bytes: bytes, last: bool),
    // The same for a device that has asked to join, and is not a partner yet.
    Answer(space: u64, to: bytes32, bytes: bytes, last: bool),
    // The store is about to end. This is a part of its last signed `Have` of a space.
    Have(space: u64, bytes: bytes, last: bool),
    // For the mailbox of this space: a part of a `ToMail` of frt-sync.
    Mail(space: u64, bytes: bytes, last: bool),
}

// A store answers the service.
interface SpaceSync @1 {
    // Begins with all spaces. The stream ends when the store ends in order. If the channel closes
    // without that, the store has crashed. There is only one such call in a channel.
    Follow() -> stream Out
    // How this computer can be reached.
    SetReachable(connection: bytes32, addresses: [text])
    // A device can be reached now, or cannot anymore. With a space, it is the host of that space, and
    // only that space may ask it something now. The others get their turn later.
    Reached(device: bytes32, turn: u64?)
    Lost(device: bytes32)
    // The host of a space says no to this device.
    Refused(space: u64)
    // A part of a `WireMessage`. Only the answer to the last part counts. After Busy, all of it
    // comes again later.
    Deliver(bytes: bytes, last: bool) -> Ok | Busy | Refused
    // A part of a `FromMail` of frt-sync, about the mailbox of this space. The same counts as for
    // `Deliver`.
    Mail(space: u64, bytes: bytes, last: bool) -> Ok | Busy | Refused
}
