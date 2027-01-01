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
