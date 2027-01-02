// FRT broker IPC interfaces and persistent state wire schema.
// Compiled by `frt-ipc-gen` via `crates/frt-broker/build.rs`.
//
// Wire nesting depth of `BrokerState` is at most 7 (<= MAX_DEPTH = 8):
//   BrokerState (1) -> grants list (2) -> GrantRecord (3) -> GrantChoices (4)
//   -> explicit_tables list (5) -> StoredTableGrant (6) -> read/insert/update/condition (7).

// ============================================================================
// Persistent broker state (`~/.local/share/frt/broker/state`)
// ============================================================================

record PublisherRecord {
    key: bytes32,
    first_seen_unix_secs: u64,
}

record InstalledApp {
    package_hash: bytes32,
    version: u64,
    allow_jit: bool,
    allow_background: bool,
}
// Chosen by the user. Memory is in bytes. The weight is the share of the processor. An app that
// leaves changes of its live queries unread for longer than `unread_ms` gets new rows afterwards.
record AppLimits {
    memory: u64,
    threads: u32,
    weight: u32,
    unread_ms: u32,
}

record AppRecord {
    id: u64,
    publisher: bytes32,
    name: text,
    installed: InstalledApp?,
    removed: bool,
    limits: AppLimits?,
}

record DatabaseRecord {
    id: bytes32,
    defining_app: u64,
    name: text,
    // Each database is a device of its own. All its keys come from this.
    device_seed: secret32,
    schema_hash: bytes32,
}

union GrantObject {
    Database(bytes32),
}

union GrantSource {
    Install,
    Prompt,
    Picked,
    PassedOnBy(u64),
}

union GrantUntil {
    Revoked,
    Date(u64),
    AppCloses,
    Once,
}

record StoredTableGrant {
    table: text,
    read: [text],
    insert: [text],
    update: [text],
    delete: bool,
    condition: text?,
}

record GrantChoices {
    spaces: [u64]?,
    accepted_optional: [text],
    explicit_tables: [StoredTableGrant],
    passed_on_name: text?,
}

record GrantRecord {
    id: u64,
    holder: u64,
    object: GrantObject,
    from: GrantSource,
    until: GrantUntil,
    choices: GrantChoices,
}

// How others reach this computer, as the user has chosen.
record NetworkRecord {
    // Whether to announce this computer in local networks, and to look for others there.
    announce: bool,
    // An address that the user knows, for example the one of the router: an IP address with a port.
    entered: text?,
}

// What the user wants to be called. Others believe the card with the highest number.
record OwnName {
    name: text,
    number: u64,
}

// What the user calls somebody else. Nobody else hears of it.
record GivenName {
    person: bytes32,
    name: text,
}

// What the user calls a computer of theirs. Nobody else hears of it.
record DeviceName {
    connection: bytes32,
    name: text,
}

record BrokerState {
    generation: u64,
    next_app_id: u64,
    next_grant_id: u64,
    publishers: [PublisherRecord],
    apps: [AppRecord],
    databases: [DatabaseRecord],
    grants: [GrantRecord],
    network: NetworkRecord,
    me: OwnName?,
    people: [GivenName],
    devices: [DeviceName],
    layout: bytes,
}

// ============================================================================
// Members of spaces (`~/.local/share/frt/broker/spaces`)
// ============================================================================

// Reader = 0, Writer = 1, Owner = 2.
record MemberRecord {
    person: bytes32,
    role: u8,
    // What the person wants to be called.
    name: text?,
    // Those that were not removed.
    devices: [bytes32],
}

// The last word of a store, so that nobody has to start it for this.
record SpaceRecord {
    database: bytes32,
    space: u64,
    // What its owners call it.
    name: text?,
    members: [MemberRecord],
    // Until when somebody may still come with an invitation, in Unix seconds. It can be over.
    invited_until: u64?,
    // A server keeps messages for it.
    server: bool,
    // Somebody has removed this computer from it. The members are the ones from before.
    removed: bool,
}

// A space that this computer does not have, and why it is still in the list.
union AwayKind {
    // It wants to join.
    Joining,
    // It is leaving, and somebody else has to remove it.
    Leaving,
    // It has left. The same device can never come back.
    Left,
}

record AwayRecord {
    database: bytes32,
    space: u64,
    kind: AwayKind,
}

// An invitation that the user has made. The broker signs nothing for anybody without one.
record InvitedRecord {
    database: bytes32,
    space: u64,
    secret_hash: bytes32,
    // None if it is only for another device of the user.
    role: u8?,
    // In Unix seconds.
    expires: u64,
    // The device that has come with it.
    used_by: bytes32?,
    // The computer of the user that it is for.
    computer: bytes32?,
    // That computer was removed since then, so its device may not come again.
    withdrawn: bool,
}

// What the user has seen of what went wrong in a space.
record SeenRecord {
    database: bytes32,
    space: u64,
    // The own change with the highest number that was refused.
    refused: u64,
    stopped: bool,
}

// An invitation from the other device of the user. It waits until the app of the space is there.
record OfferedRecord {
    invitation: text,
}

record SpaceList {
    spaces: [SpaceRecord],
    away: [AwayRecord],
    invited: [InvitedRecord],
    seen: [SeenRecord],
    offered: [OfferedRecord],
}

// ============================================================================
// Runtime IPC interfaces (`Broker @1`, `StoreControl @1`). What an app says to a store is in
// `crates/frt-store/interfaces/store.frt`.
// ============================================================================

interface Broker @1 {
    // Both channels go to the store itself. The first one is a `Database`, and the second one is the
    // `LiveGroup` that belongs to it.
    // Unavailable: the app has the right, but its store does not start now. It can ask again.
    RequestDatabase(name: text) -> Granted(channel: handle<channel>, live: handle<channel>) | Denied | Unavailable
    // The app has saved what Suspend or Stop with this number asked for. The broker freezes or ends
    // it at once instead of at the deadline. An old number changes nothing.
    Ready(number: u64)

    event Revoked(grant: u64)
    // Nobody sees the app any more. It is frozen at the deadline, whether it is ready or not.
    event Suspend(number: u64, deadline_ms: u32)
    // The app is visible again. It may or may not have been frozen since Suspend.
    event Resume()
    // The app shows this pane. The channel is a `Pane` that the UI service serves. If it closes while the
    // app goes on, the UI service has ended, and the same pane comes again with a new channel.
    // Without a space, the user has not chosen one yet. `me` is the number of the person in it.
    event Pane(pane: u64, kind: text, space: u64?, me: u64, channel: handle<channel>)
    // The app ends at the deadline. It can also end by itself before.
    event Stop(number: u64, deadline_ms: u32)
}

record StoreGrant {
    spaces: [u64]?,
    tables: [StoredTableGrant],
    query_ms: u64,
    query_memory_bytes: u64,
    indexes: u32,
    unread_ms: u64,
}

record AppGrant {
    app_id: u64,
    grant: StoreGrant,
}

// What an owner decides about a space. Keys and certificates are as in frt-sync.
// Reader = 0, Writer = 1, Owner = 2.
union Wish {
    AddMember(person: bytes, role: u8),
    SetRole(person: bytes, role: u8),
    RemoveMember(person: bytes),
    AddDevice(cert: bytes),
    RemoveDevice(person: bytes, device: bytes),
    SetSpaceName(name: text),
    // A `Server` of frt-sync, or none anymore.
    SetServer(server: bytes?),
    // `SetSigners` as a `GovOp` of frt-sync.
    SetSigners(op: bytes),
}

record DeviceRecord {
    device: bytes32,
    // The computer that it is on, once it has said so.
    connection: bytes32?,
    connected: bool,
    // Unix time in milliseconds, if there was any contact since the store was opened.
    last_contact_ms: u64?,
}

// See `SpaceState` in frt-store. The lists contain only the last ones if there are very many.
record SpaceStateRecord {
    name: text?,
    own_last: u64,
    confirmed_through: u64,
    arrived_through: u64,
    blocked: [u64],
    refused: [u64],
    stopped: text?,
    server: ServerRecord?,
    // The device that decides the order.
    home: bytes32,
    removed_by: bytes32?,
    // Devices of the user that were let in here, and that the home has not confirmed yet.
    joining: [bytes32],
    // Those of the user come first.
    devices: [DeviceRecord],
}

// The server of a space. With `leaving`, an owner has removed it, and it does not know yet.
record ServerRecord {
    key: bytes32,
    addresses: [text],
    leaving: bool,
    // The `Server` of frt-sync.
    entry: bytes,
}

// How far a store is with a space that it does not have. See `Stage` in frt-store.
union AwayStage {
    Asking,
    Preview(members: u32, rows: u64),
    WaitingForHome,
    // In bytes. The total is 0 before the first part.
    Copying(done: u64, total: u64),
    Joined,
    Refused,
    Leaving(deleted: bool),
    Deleting,
    Gone,
}

// db_names lists the local database names declared in the manifest.
// An unscoped queries.sql is valid only for a single declared database.
interface StoreControl @1 {
    // The store may not make channels, so the broker makes both. The one for live queries closes with
    // the other one, and only that one has a number.
    // `run` changes when all processes of the app have ended. Until then, the store counts what they
    // may still have of its memory. An app with too many channels is denied.
    // `package` is the one that the process was started from. After an update, older ones may still run,
    // and the numbers of their queries mean something else. An unknown one is denied.
    // A store that must be opened again does not answer AddApp. When its channel closes, the broker
    // asks the next store.
    AddApp(app_id: u64, run: u64, package: bytes32, grant_id: u64, number: u64, channel: handle<channel>, live: handle<channel>) -> Ok | Denied
    Check(schema: handle<file>, queries: handle<file>?, db_name: text, db_names: [text], grant: StoreGrant) -> Ok | Refused(reason: text)
    // `cert` is the DeviceCert of frt-sync: the person has signed that this device is theirs. The store
    // never gets the key of the person. `card` is the PersonCard, if the user has chosen a name.
    Open(schema: handle<file>, device_seed: secret32, cert: bytes, card: bytes?) -> Ok | Refused(reason: text)
    CreateSpace(space: u64) -> Ok | Refused(reason: text)
    // The first half of a decision. The store says what is missing for the signature: the number of
    // the change, the tag of the new epoch, and which devices are told that they were removed. The
    // broker already knows everything else, and takes nothing else from the store.
    Govern(space: u64, wish: Wish) -> Sign(number: u64, new_tag: bytes?, removed: [bytes]) | Refused(reason: text)
    // The second half, for the last `Govern` or `Admit`. `ops` and `notices` are the SignedGovOps and
    // the RemovedNotices of frt-sync. After Again, another change has taken the number, and all of it
    // begins again.
    Decide(ops: [bytes], notices: [bytes]) -> Saved(number: u64) | Again | Refused(reason: text)
    Apps() -> Installed(apps: [AppGrant]) | Refused(reason: text)
    Install(app_id: u64, package: bytes32, grant: StoreGrant, queries: handle<file>?, db_name: text, db_names: [text]) -> Ok | Refused(reason: text)
    ChangeGrant(app_id: u64, grant: StoreGrant) -> Ok | Refused(reason: text)
    // An old one still runs, but is not installed anymore. Its indexes do not count.
    OpenApp(app_id: u64, package: bytes32, old: bool, queries: handle<file>?, db_name: text, db_names: [text]) -> Ok | Refused(reason: text)
    Remove(app_id: u64) -> Removed(channels: u32) | Refused(reason: text)
    // The sync service is at the other end of `channel`, and the store answers `SpaceSync` there. It
    // takes the place of the last one.
    AddSync(channel: handle<channel>) -> Ok | Denied
    // `publisher`, `app`, `version`, `database` and `schema_hash` name the database for whoever joins, and
    // `connection` and `addresses` say where this computer is.
    Invite(space: u64, name: text, role: u8?, expires: u64, publisher: bytes32, app: text, version: u64, database: text, schema_hash: bytes32, connection: bytes32, addresses: [text]) -> Invited(invitation: text) | Refused(reason: text)
    // What to do with the request of `JoinAsked`, for which the user has made an invitation.
    // Sign: the changes that admit the device are missing. The first one has this number. If its
    // person is not a member yet, there are two of them. After `Decide`, the broker calls this again.
    // Wrap: the device may have this key of the current epoch, but only the person can say so. The
    // answer is `Package`.
    // Done: nothing is left to sign. The store has answered, if there was anything to say.
    Admit(request: bytes) -> Sign(number: u64, adds_member: bool) | Wrap(epoch: u64, key: secret32) | Done | Refused(reason: text)
    // An EpochKeyPackage of frt-sync, for the last `Admit`.
    Package(package: bytes) -> Ok | Refused(reason: text)
    // The user has not invited whoever sent this request.
    TurnAway(request: bytes) -> Ok | Refused(reason: text)
    // Ask the owner's device what a space is. It ends with `Away` and a preview or a refusal, or when
    // the store ends.
    Look(invitation: text) -> Ok | Refused(reason: text)
    // Get the space of an invitation, for as long as it takes.
    Join(invitation: text) -> Ok | Refused(reason: text)
    // `request` is a LeaveRequest of frt-sync. This also ends `Look` and `Join`.
    Leave(request: bytes) -> Ok | IsHome | NobodyCan | NobodyKnown | Refused(reason: text)
    SpaceState(space: u64) -> State(state: SpaceStateRecord) | Refused(reason: text)
    // Whether anybody sees an app of this database. Then others hear of changes at once.
    SetVisible(visible: bool)
    // The user has chosen another name. This is the new PersonCard.
    SetCard(card: bytes) -> Ok | Refused(reason: text)
    // The answer to `ListWanted`: a `Register` request of frt-box. None if the person of this computer is
    // not an owner.
    ListSigned(space: u64, id: u32, list: bytes?)

    event ChannelClosed(number: u64)
    // The members of a space: when the store opens, and after each change. A long list comes in
    // several events. A person whose devices are in two of them is in both. With `removed`, somebody
    // has removed this computer from the space. The store forgets that when it closes.
    event Members(space: u64, name: text?, first: bool, members: [MemberRecord], last: bool, invited_until: u64?, server: bool, removed: bool)
    // `SpaceState` is different now. Comes again only after somebody has asked for it.
    event SpaceChanged(space: u64)
    // Somebody else has sent something for this database, so it is in use.
    event MessageTaken()
    // The store is so far with a space that it does not have, or does not have anymore.
    event Away(space: u64, stage: AwayStage)
    // A device wants to join, with this JoinRequest of frt-sync. The answer is `Admit` or `TurnAway`.
    event JoinAsked(request: bytes)
    // A device wants to be removed, with this LeaveRequest of frt-sync.
    event LeaveAsked(request: bytes)
    // These connections may use the mailbox of the space from now on. `server` is the Server of
    // frt-sync. With `adds_only`, the store does not know all connections yet, and nobody is taken off the
    // list. The answer is `ListSigned`.
    event ListWanted(space: u64, id: u32, server: bytes, tag: bytes32, replaces: bytes32?, number: u64, connections: [bytes32], adds_only: bool)
    // These owners have to get the key that signs for the `Server`. With `replaces`, a new one.
    event SignersWanted(space: u64, server: bytes, replaces: bool, owners: [bytes32])
}
