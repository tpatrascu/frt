//! What the user has done, in the words of Masonry.

use std::str::FromStr;
use std::sync::Arc;

use frt_ipc::handle::RegionFd;
use frt_ipc::{MappedRegion, RegionId};
use masonry_core::core::keyboard::{Code, Key, KeyState, Location, NamedKey};
use masonry_core::core::pointer::{
    PointerButton, PointerButtons, PointerId, PointerInfo, PointerScrollEvent, PointerState,
    PointerType,
};
use masonry_core::core::{
    CursorIcon, Ime, KeyboardEvent, Modifiers, PointerButtonEvent, PointerEvent, PointerUpdate,
    ScrollDelta, TextEvent,
};
use masonry_core::dpi::PhysicalPosition;
use masonry_core::kurbo::Point;

use crate::remote::proto::{self, ComposeStep, Cursor, PointerKind};

/// Something that the user has pasted or dropped, and that no element takes by itself.
#[derive(Debug, Clone)]
pub struct Received {
    pub kind: String,
    /// Where it was dropped, in points.
    pub at: Option<Point>,
    pub content: Arc<MappedRegion>,
}

impl Received {
    pub(crate) fn new(kind: String, at: Option<Point>, content: RegionFd) -> Option<Self> {
        let size = content.size();
        let content = MappedRegion::map(RegionId(0), content, size, false).ok()?;
        Some(Self {
            kind,
            at,
            content: Arc::new(content),
        })
    }

    pub fn is_text(&self) -> bool {
        self.kind.starts_with("text/plain")
    }

    /// Letters that cannot be read become question marks.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(self.content.as_slice()).into_owned()
    }
}

fn modifiers(held: &proto::Modifiers) -> Modifiers {
    let mut all = Modifiers::empty();
    all.set(Modifiers::SHIFT, held.shift);
    all.set(Modifiers::CONTROL, held.control);
    all.set(Modifiers::ALT, held.alt);
    all.set(Modifiers::META, held.logo);
    all
}

pub(crate) fn key(
    name: &str,
    text: Option<String>,
    held: &proto::Modifiers,
    down: bool,
    repeat: bool,
) -> TextEvent {
    let key = match text {
        Some(text) => Key::Character(text),
        None => Key::from_str(name).unwrap_or(Key::Named(NamedKey::Unidentified)),
    };
    TextEvent::Keyboard(KeyboardEvent {
        state: if down { KeyState::Down } else { KeyState::Up },
        key,
        // The app does not need to know the place of a key, and the UI service does not tell.
        code: Code::Unidentified,
        location: Location::Standard,
        modifiers: modifiers(held),
        repeat,
        is_composing: false,
    })
}

pub(crate) fn compose(step: ComposeStep) -> TextEvent {
    TextEvent::Ime(match step {
        ComposeStep::Preedit { text, cursor } => {
            let cursor = cursor.map(|at| at as usize);
            let cursor = cursor.filter(|at| text.is_char_boundary(*at));
            Ime::Preedit(text, cursor.map(|at| (at, at)))
        }
        ComposeStep::Commit { text } => Ime::Commit(text),
    })
}

fn button(number: u8) -> Option<PointerButton> {
    Some(match number {
        0 => PointerButton::Primary,
        1 => PointerButton::Auxiliary,
        2 => PointerButton::Secondary,
        3 => PointerButton::X1,
        4 => PointerButton::X2,
        _ => return None,
    })
}

/// What Masonry gets for one event of the pointer, in this order.
pub(crate) fn pointer(
    kind: PointerKind,
    (x, y): (f32, f32),
    held: u8,
    keys: &proto::Modifiers,
    scale: f64,
    time: u64,
) -> Vec<PointerEvent> {
    let pointer = PointerInfo {
        pointer_id: Some(PointerId::PRIMARY),
        persistent_device_id: None,
        pointer_type: PointerType::Mouse,
    };
    let mut buttons = PointerButtons::new();
    for (bit, number) in [(1, 0), (4, 1), (2, 2), (8, 3), (16, 4)] {
        if held & bit != 0 {
            button(number).into_iter().for_each(|it| buttons.insert(it));
        }
    }
    let state = |count| PointerState {
        time,
        position: PhysicalPosition::new(f64::from(x) * scale, f64::from(y) * scale),
        buttons,
        modifiers: modifiers(keys),
        count,
        ..PointerState::default()
    };
    let moved = PointerEvent::Move(PointerUpdate {
        pointer,
        current: state(0),
        coalesced: Vec::new(),
        predicted: Vec::new(),
    });
    match kind {
        PointerKind::Enter => vec![PointerEvent::Enter(pointer), moved],
        PointerKind::Leave => vec![PointerEvent::Leave(pointer)],
        PointerKind::Move => vec![moved],
        PointerKind::Down {
            button: number,
            clicks,
        } => vec![PointerEvent::Down(PointerButtonEvent {
            button: button(number),
            pointer,
            state: state(clicks),
        })],
        PointerKind::Up { button: number } => vec![PointerEvent::Up(PointerButtonEvent {
            button: button(number),
            pointer,
            state: state(1),
        })],
        PointerKind::Wheel { dx, dy } => {
            // Masonry counts how far the content moves, and not what is visible of it.
            let way = PhysicalPosition::new(-f64::from(dx) * scale, -f64::from(dy) * scale);
            vec![PointerEvent::Scroll(PointerScrollEvent {
                pointer,
                delta: ScrollDelta::PixelDelta(way),
                state: state(0),
            })]
        }
    }
}

pub(crate) fn cursor(icon: CursorIcon) -> Cursor {
    match icon {
        CursorIcon::Pointer => Cursor::Hand,
        CursorIcon::Text | CursorIcon::VerticalText => Cursor::Text,
        CursorIcon::Wait | CursorIcon::Progress => Cursor::Wait,
        CursorIcon::Move | CursorIcon::Grab | CursorIcon::Grabbing | CursorIcon::AllScroll => {
            Cursor::Move
        }
        CursorIcon::NotAllowed | CursorIcon::NoDrop => Cursor::NotAllowed,
        CursorIcon::ColResize | CursorIcon::EwResize => Cursor::ResizeColumn,
        CursorIcon::RowResize | CursorIcon::NsResize => Cursor::ResizeRow,
        _ => Cursor::Arrow,
    }
}
