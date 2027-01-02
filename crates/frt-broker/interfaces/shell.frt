// What the UI service says to the broker. Only the one that the broker has started gets this channel.

// Who has chosen a name. The UI service shows the difference, since anybody can call themselves
// anything.
union NamedBy {
    // This user.
    User,
    // The owner of the space.
    Owner,
    // The app or the person itself.
    Itself,
}

// At most 64 characters each.
record AppName {
    id: u64,
    text: text,
    by: NamedBy,
}

record SpaceName {
    id: u64,
    text: text,
    by: NamedBy,
}

record PersonName {
    key: bytes,
    text: text,
    by: NamedBy,
    // Somebody else in the space is called the same, so only the key shows who it is.
    same: bool,
}

// A way for data that did not exist before.
record Path {
    from: SpaceName,
    to: SpaceName,
    through: [AppName],
    seen_by: [PersonName],
    // How many others see it.
    more: u32,
}

// A line of the page on which the user installs an app.
record InstallItem {
    // Counted from 0.
    number: u32,
    what: text,
    // Of the developer.
    reason: text?,
    // The user can leave it out.
    optional: bool,
    // The user has it already, from the version before.
    chosen: bool,
    // The user can choose among these.
    spaces: [SpaceName],
    // What counts at first. Without a list, all of them, also those that come later.
    first: [u64]?,
}

union PromptKind {
    // The app asks for something in its manifest.
    Item(needs: text, spaces: [SpaceName]),
    // Somebody joins a space, and sees more than the space itself. If it is not `own`, it has happened
    // already.
    Grows(space: SpaceName, who: PersonName, own: bool),
    // The user has opened a package. `unavailable` is what this version of FRT does not have.
    Install(version: u64, previous: u64?, is_new_publisher: bool, items: [InstallItem],
            unavailable: [text]),
}

record Prompt {
    number: u64,
    app: AppName,
    // The key of whoever has signed it.
    publisher: bytes,
    // The process that asks, if there is one.
    launch: u64?,
    kind: PromptKind,
    // Of the app, at most 200 characters.
    reason: text?,
    // At most 5. They are possible if the user allows everything that is offered here. Whoever chooses
    // less may still make some of them possible, in another way.
    paths: [Path],
    more: u32,
    // Some of them are not counted, because a store has not said yet who is in its spaces.
    may_miss_paths: bool,
}

record InstallChoice {
    number: u32,
    // Without a list, all of them.
    spaces: [u64]?,
}

union Choice {
    Allow(spaces: [u64]),
    // For Install. Whatever is not in it is left out.
    Install(items: [InstallChoice]),
    Deny,
    Close,
}

record AppLimits {
    memory_bytes: u64,
    threads: u32,
    // Compared with other apps. Usually 100.
    cpu_weight: u32,
}

record AppInfo {
    app: AppName,
    publisher: bytes,
    version: u64,
    limits: AppLimits,
    // What else it may do, in the words of the page on which it was installed.
    rights: [text],
    // What the user has refused for good, as AllowAgain needs it.
    refused: [text],
    // The number of its process, if it runs.
    launch: u64?,
}

record GrantInfo {
    id: u64,
    app: u64,
    needs: text,
    // Without a list, all of them.
    spaces: [SpaceName]?,
}

union Role {
    Reader,
    // Can also read.
    Writer,
    // Can do everything, also invite others.
    Owner,
}

// The last one in a space that was heard of: who, and when.
record Contact {
    who: PersonName,
    // Another computer of this user.
    is_me: bool,
    is_connected: bool,
    at_ms: u64?,
}

record SpaceStatus {
    // No other computer is in the space, so everything is only on this one.
    is_alone: bool,
    // Changes that are only on this computer. None if it is the only one.
    waiting: u64,
    // Changes that were refused, and that the user has not seen yet.
    refused: u32,
    // Why nothing goes on here, if the user has not seen it yet.
    stopped: text?,
    contact: Contact?,
}

union SpaceWay {
    Here,
    // Somebody has removed this computer.
    Removed,
    // The space is not here yet. It waits for the computer that has invited.
    Asking,
    // That one was reached, and waits for the home of the space.
    WaitingForHome,
    Copying(done: u64, total: u64),
    Refused,
    Leaving,
    // It is on another computer of the user, and the app for it is missing here.
    NeedsApp(app: text, version: u64),
}

record SpaceInfo {
    // Empty if it has no place here yet.
    database: bytes,
    name: SpaceName,
    // The app that the space belongs to.
    app: text,
    // The apps that may see it.
    apps: [u64],
    way: SpaceWay,
    // Of this user.
    role: Role?,
    members: u32,
    // Whose computer decides the order of all changes. None if the store has not said yet.
    home: PersonName?,
    is_home: bool,
    // None if the store has not said anything since the broker has started.
    status: SpaceStatus?,
}

record MemberInfo {
    person: PersonName,
    role: Role,
    is_me: bool,
    devices: u32,
    is_connected: bool,
    last_contact_ms: u64?,
}

// Where a space can be made.
record Place {
    database: bytes,
    name: text,
    app: text,
}

record Computer {
    // The key of its connections.
    connection: bytes,
    name: text?,
    is_here: bool,
    is_connected: bool,
    last_contact_ms: u64?,
    spaces: u32,
}

// Why a computer can still be in a space.
union KeptWhy {
    // It is the home.
    IsHome,
    // It may work later.
    Failed,
    // This computer is not in the space yet, so it cannot remove anybody there.
    NotHere,
}

// A computer could not be removed from this space.
record KeptIn {
    space: SpaceName,
    why: KeptWhy,
}

record Network {
    // Show this computer to others in the same network.
    announces: bool,
    // Where others reach it from outside, if the user has entered something.
    address: text?,
}

union Nameable {
    // What the user is called, everywhere.
    Me,
    // Only for this user.
    Person(key: bytes),
    // For all members.
    Space(database: bytes, space: u64),
    // Only for this user.
    Computer(connection: bytes),
}

interface Shell @1 {
    // At most one prompt is open. It stays the same until it is answered or gone.
    Prompt() -> Open(prompt: Prompt) | None
    Answer(number: u64, choice: Choice) -> Ok | TooEarly | Gone

    // The user has closed it.
    PaneClosed(pane: u64)
    SetVisible(launch: u64, visible: bool)
    SetFocus(launch: u64?)
    // The user has dropped files on a pane of this process. These are their addresses. The app gets them
    // as if it had asked for them and the user had picked them.
    Dropped(launch: u64, files: [text])

    Apps() -> stream AppInfo
    Grants(app: u64) -> stream GrantInfo
    // Which data could reach whom now. After Busy, some may be missing, because rights or members have
    // changed too often meanwhile, or a store has not said yet who is in its spaces.
    Paths() -> stream Path
    Revoke(grant: u64)
    // Forgets that the user has refused it.
    AllowAgain(app: u64, item: text)
    Start(app: u64) -> Ok | Refused(reason: text)
    Stop(launch: u64)
    Layout() -> bytes
    // At most 64 KiB, less what a message needs itself.
    SetLayout(layout: bytes)
    // So that a dialog of another program can be attached to the window.
    WindowHandle(handle: text)

    // With the spaces that are on their way. This starts no store.
    Spaces() -> stream SpaceInfo
    // Who is in this space. Starts its store.
    Members(database: bytes, space: u64) -> stream MemberInfo
    // The user has read what went wrong there.
    Seen(database: bytes, space: u64)
    Places() -> stream Place
    NewSpace(database: bytes, name: text) -> Ok | Failed(reason: text)
    Me() -> text?
    // Without a name, the given one is forgotten.
    SetName(what: Nameable, name: text?) -> Ok | Failed(reason: text)

    // The user has read what an invitation would make possible if `agreed`. Otherwise it is asked first
    // whenever there is something.
    Invite(database: bytes, space: u64, role: Role, agreed: bool)
        -> Invited(text: text, expires: u64)
         | Ask(paths: [Path], more: u32, may_miss_paths: bool)
         | Failed(reason: text)
    IsUsed(invitation: text) -> bool
    // The first call asks for the preview. After StatusChanged, the same call says what has come.
    Look(invitation: text)
        -> Asking(owner: PersonName)
         | Preview(name: text, app: text, owner: PersonName, members: u32, rows: u64)
         | Refused
         | Cannot(reason: text)
    StopLooking(invitation: text)
    Join(invitation: text) -> Ok | Failed(reason: text)
    Leave(database: bytes, space: u64) -> Ok | Failed(reason: text)

    Computers() -> stream Computer
    RemoveComputer(connection: bytes) -> Removed(spaces: u32, kept: [KeptIn]) | Failed(reason: text)
    // Shows a code on a new computer. Ends a pairing that was there before.
    PairingCode() -> Ok | Failed(reason: text)
    // The code of the new computer, entered on the old one.
    PairWith(code: text) -> Ok | Failed(reason: text)
    Pairing()
        -> None
         | Waiting(code: text)
         | Connecting
         | Compare(digits: text, is_old: bool)
         | Giving
         | Done(spaces: u32)
         | Failed(reason: text)
    // Only on the old computer.
    AgreeToPair(same: bool) -> Ok | Failed(reason: text)
    StopPairing()

    Network() -> Network
    SetNetwork(network: Network) -> Ok | Failed(reason: text)

    event PromptsChanged() @coalesce
    // The app has the other end of the channel, which is a `Pane` that the UI service serves.
    event PaneWanted(pane: u64, launch: u64, app: AppName, kind: text, channel: handle<channel>)
    event PaneGone(pane: u64)
    event StatusChanged() @coalesce
    // The user has opened FRT, so there has to be a window.
    event Opened() @coalesce
    // There is a screen reader. This is a connection to its bus, on which nobody has said anything yet. The
    // user has this number there.
    event ReaderHere(bus: handle<channel>, user: u32)
    event ReaderGone()
}
