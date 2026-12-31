// What an app says to the UI service about one pane, and what it hears from it.
//
// The app draws into buffers of the UI service and never sends a handle. Positions and sizes are in
// points, those inside of a buffer in pixels. Each input names the frame that was visible then.

// Chosen by the app, and smaller than 2^31. It stays the same for as long as the layer exists. Popups
// get larger numbers from the UI service.
type LayerId = u32
// Counted for each pane by the UI service. Never used again.
type BufferId = u32
type FrameId = u64

record Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

record PixelRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

// The user moves what is in this layer, without asking the app. The layers in it have their places from
// the beginning of the content, and are visible only within this one. Where one is missing, there are
// grey lines.
record Scroll {
    // From the beginning of the content to its end.
    length: f64,
    // Where a new layer begins. Afterwards, only the user and `moved` change it.
    offset: f64,
    // How far the app has moved the content since its last commit, for example because there are new
    // rows above the visible ones.
    moved: f64,
    // The distance of the grey lines.
    row: f32,
}

union Content {
    // Red, green, blue and opacity, one byte each. The colours are already multiplied by the opacity.
    // `source` is the part of the buffer that is shown. Whatever is not in `changed` looks as before.
    Pixels(buffer: BufferId, source: PixelRect, opaque: bool, changed: [PixelRect]),
    // The same order, in one number. The lowest byte is red.
    Color(rgba: u32),
}

record Layer {
    id: LayerId,
    // Without one, it belongs to the pane itself.
    parent: LayerId?,
    // Among those with the same parent. The highest one is in front.
    order: i32,
    // From the corner of the parent.
    position: Rect,
    // Nothing outside of it is visible. From the corner of the parent as well.
    clip: Rect?,
    scroll: Scroll?,
    content: Content,
}

// Why a commit changed nothing at all.
union Why {
    TooManyLayers,
    TooOften,
    UnknownBuffer(layer: LayerId),
    UnknownParent(layer: LayerId),
    Circle(layer: LayerId),
    OutsideOfBuffer(layer: LayerId),
    WrongSize(layer: LayerId),
    WrongFrame,
    // It belongs to the popups.
    WrongId(layer: LayerId),
}

union Cursor {
    Arrow,
    Hand,
    Text,
    Wait,
    Move,
    NotAllowed,
    ResizeColumn,
    ResizeRow,
    Hidden,
}

union Purpose {
    Text,
    ManyLines,
    // Never given to an input method that learns.
    Password,
    Number,
    Email,
    Address,
}

union PointerKind {
    Enter,
    Leave,
    Move,
    // 0 is the left button, 1 the middle one, 2 the right one. The second click of a double click has 2
    // in `clicks`.
    Down(button: u8, clicks: u8),
    // Comes to the pane in which the button went down, wherever the pointer is now.
    Up(button: u8),
    // In points. For whatever the UI service does not move itself.
    Wheel(dx: f32, dy: f32),
}

// The pointer is over a layer whose content the user moves. This is how far it was moved in the frame
// that the event names.
record Within {
    layer: LayerId,
    offset: f64,
}

// Those of the keyboard. A pane without the focus never hears of them.
record Modifiers {
    shift: bool,
    control: bool,
    alt: bool,
    logo: bool,
}

union ComposeStep {
    // The cursor counts bytes in the text. Without one, it is hidden.
    Preedit(text: text, cursor: u32?),
    Commit(text: text),
}

// Every pane needs the first three. Others only for letters that those do not have.
union FontPurpose {
    Text,
    Code,
    Emoji,
    Other,
}

record FontInfo {
    id: u32,
    purpose: FontPurpose,
    family: text,
    // Which font of a file that contains several.
    index: u32,
    size: u64,
}

// What an element is for whoever cannot see it. Others are a Group.
union AccessRole {
    Group,
    Label,
    Heading,
    Button,
    CheckBox,
    Switch,
    RadioButton,
    RadioGroup,
    TextInput,
    ManyLines,
    // Whatever is written in it is never said.
    Password,
    Document,
    // A part of the text of the element above. It has a `run`, and nothing below it.
    TextRun,
    Image,
    List,
    ListItem,
    Menu,
    MenuItem,
    ComboBox,
    Slider,
    SpinButton,
    Progress,
    ScrollView,
    ScrollBar,
    Splitter,
    Disclosure,
    Tooltip,
}

// What can be done with an element without a pointer.
union AccessAct {
    Press,
    Focus,
    Increase,
    Decrease,
    // To the text or the number that the event has.
    SetValue,
    // The part of the text that the event has.
    Select,
    // Make it visible. A row that is not drawn has its elements afterwards.
    ScrollTo,
}

record AccessNumber {
    value: f64,
    min: f64,
    max: f64,
}

// A piece of text that looks the same everywhere and is on one line. Its text is the `value`.
record AccessRun {
    // Of each letter: its bytes, where it begins and how wide it is, from the left end of the run.
    lengths: bytes,
    begins: [f32],
    widths: [f32],
    // The letters with which words begin.
    words: bytes,
    // It is on the same line as the element before.
    continues: bool,
}

record AccessPoint {
    node: u64,
    letter: u32,
}

record AccessSelection {
    from: AccessPoint,
    // Where the cursor is.
    to: AccessPoint,
}

record AccessNode {
    // Chosen by the app. It stays the same for as long as the element exists.
    id: u64,
    role: AccessRole,
    // Each element is below exactly one other, and at most 60 deep.
    children: [u64],
    // In its own coordinates.
    bounds: Rect?,
    // To the coordinates of the element above: six numbers, or none if they are the same.
    transform: [f64],
    // At most 4,000 bytes each, and the value 64 KiB.
    label: text?,
    description: text?,
    value: text?,
    placeholder: text?,
    number: AccessNumber?,
    checked: bool?,
    expanded: bool?,
    disabled: bool,
    read_only: bool,
    hidden: bool,
    // Which one it is in its list, counted from 0, and how long the list is.
    position: u32?,
    count: u32?,
    acts: [AccessAct],
    run: AccessRun?,
    selection: AccessSelection?,
}

// Everything that has changed since the last one. Whatever is not below the root afterwards is gone.
record AccessUpdate {
    // Always the same one.
    root: u64,
    focus: u64,
    changed: [AccessNode],
}

interface Pane @1 {
    // One Frame follows: at once, or if the app has just drawn, when the desktop takes the next picture.
    RequestFrame()
    NewBuffer(width: u32, height: u32) -> Buffer(id: BufferId, area: handle<staging>) | TooLarge
    FreeBuffer(id: BufferId)
    // All of it appears at once, or nothing does.
    Commit(frame: FrameId, changed: [Layer], removed: [LayerId]) -> Ok | Refused(why: Why)

    SetCursor(cursor: Cursor)
    // Where text is being written, for input methods. Without a place, there is nothing to write into.
    SetTextArea(area: Rect?, purpose: Purpose)
    // Only in the 5 seconds after the user has done something in this pane. It is the same content for
    // all of these kinds.
    Copy(kinds: [text], buffer: BufferId, length: u32) -> Ok | NotAllowed
    // The same, but it hangs at the pointer, whose button is still down. The picture is ours.
    Drag(kinds: [text], buffer: BufferId, length: u32) -> Ok | NotAllowed
    // A menu or something like it, which can leave the window. Only in the 5 seconds after the user has
    // done something in this pane, and while it has the focus. It goes below the anchor, which is a part
    // of the pane, or next to it, if the anchor is a part of another popup. Then `parent` is that one.
    // All others close. The size is cut to that of the pane, and the frame around it is ours.
    //
    // The layers of a popup have it as their parent. With `pastes`, its first line says "Paste". That
    // line is ours, and a click on it pastes into the pane.
    Popup(parent: LayerId?, anchor: Rect, width: f32, height: f32, pastes: bool)
        -> Opened(id: LayerId, width: f32, height: f32) | NotAllowed
    // Also after PopupClosed. Until then, commits may still name it. Its layers are gone afterwards.
    ClosePopup(id: LayerId)

    Fonts() -> [FontInfo]
    Font(id: u32) -> Font(file: handle<file>) | NotFound

    // What screen readers say, as an AccessUpdate in a buffer. Only while they are wanted, and at most 20,000
    // elements. If it is refused, the elements from before stay, and the next one has to have all of them.
    AccessTree(buffer: BufferId, length: u32) -> Ok | Refused(why: text)

    event Configure(width: f32, height: f32, scale: f32, dark: bool) @coalesce
    // It will probably be seen at this time, or zero if nobody knows. The time is that of Shown.
    event Frame(number: FrameId, shown_at_ns: u64) @coalesce
    event Shown(number: FrameId, at_ns: u64) @coalesce
    event Released(buffer: BufferId)
    // Nobody has seen the pane for long, and all of its buffers are empty now. The next commit has
    // everything in it.
    event Redraw() @coalesce
    // The user has moved the content of a layer. The app draws what is between these two places next, and
    // what is visible first. All of them count for the content as it was in this frame, which is the last
    // one that the UI service knew. If the app has moved the content since then, it adds that.
    event Scrolled(frame: FrameId, layer: LayerId, offset: f64, wanted_from: f64, wanted_to: f64)

    // In `buttons`, 1 is the left button, 2 the right one and 4 the middle one. Over a popup, the place
    // is counted from its corner.
    event Pointer(frame: FrameId, kind: PointerKind, popup: LayerId?, x: f32, y: f32, within: Within?,
                  buttons: u8, modifiers: Modifiers)
    // `key` has the name that the web uses for it. Only the pane with the focus gets any. When it loses
    // the focus, all keys are up.
    event Key(frame: FrameId, key: text, text: text?, modifiers: Modifiers, down: bool, repeated: bool)
    event Compose(step: ComposeStep)
    event Focus(focused: bool)

    // The user has pasted. Before, the app cannot find out what there is, or that there is anything.
    event Paste(kind: text, length: u64, content: handle<region>)
    // The user has dropped it here. Files come through the broker instead, like picked ones.
    event Drop(x: f32, y: f32, kind: text, length: u64, content: handle<region>)
    // The user has clicked somewhere else, or the pane has lost the focus or its place.
    event PopupClosed(id: LayerId)

    // There is a screen reader now, or none anymore. The first AccessTree has all elements.
    event AccessWanted(wanted: bool)
    // The user has done something with an element through the screen reader.
    event AccessAction(node: u64, act: AccessAct, text: text?, number: f64?, selection: AccessSelection?)
}
