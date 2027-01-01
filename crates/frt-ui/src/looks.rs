//! What has to be drawn again because elements have moved, or because the user is at other ones now.
//!
//! Masonry says that something looks different, but not what. Whoever sets a value marks the element with
//! it. This here finds the rest: the neighbors that a longer text has pushed away, and the element that
//! had the focus before.

use std::collections::HashMap;

use masonry::widgets::{Flex, TextInput};
use masonry_core::core::{Widget, WidgetId, WidgetRef};
use masonry_core::kurbo::Rect;

use crate::elements::WhenSlot;
use crate::host::MasonryHost;
use crate::list::KeyedListWidget;

/// So far outside of its box does an element draw: the ring of a checkbox with the focus.
const OUTSIDE: f64 = 3.0;

/// How an element was when it was drawn last.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    area: Rect,
    /// Whether it has the focus, the pointer, a pressed button, and whether it is disabled.
    states: [bool; 4],
    is_in_row: bool,
}

impl Look {
    fn of(widget: &WidgetRef<'_, dyn Widget>, is_in_row: bool) -> Self {
        let ctx = widget.ctx();
        let area = ctx.window_transform().transform_rect_bbox(ctx.paint_box());
        // These only arrange others. The pointer is above one of them in each gap.
        let only_arranges =
            widget.downcast::<Flex>().is_some() || widget.downcast::<WhenSlot>().is_some();
        // The text inside of a field has the focus, and the field draws the border for it.
        let has_focus = ctx.is_focus_target()
            || (ctx.has_focus_target() && widget.downcast::<TextInput>().is_some());
        let states = if only_arranges {
            [false; 4]
        } else {
            [
                has_focus,
                ctx.is_hovered(),
                ctx.is_active(),
                ctx.is_disabled(),
            ]
        };
        Self {
            area,
            states,
            is_in_row,
        }
    }
}

/// Parts of the window that look different.
#[derive(Default)]
pub(crate) struct Changes {
    pub(crate) outside_of_lists: Vec<Rect>,
    /// Rows have their own pictures, which move with them. So only how an element looks counts here.
    pub(crate) in_rows: Vec<Rect>,
}

/// How all elements were in the last frame.
#[derive(Default)]
pub(crate) struct Looks {
    known: HashMap<WidgetId, Look>,
}

impl Looks {
    /// Compare all elements with the last frame, and remember how they are now.
    pub(crate) fn update(&mut self, host: &MasonryHost) -> Changes {
        let mut changes = Changes::default();
        let mut now = HashMap::with_capacity(self.known.len());
        let mut next: Vec<_> = host
            .get_widget(host.content_root_id())
            .map(|root| (root, false))
            .into_iter()
            .collect();
        while let Some((widget, is_in_row)) = next.pop() {
            if widget.ctx().is_stashed() {
                continue;
            }
            let look = Look::of(&widget, is_in_row);
            let old = self.known.remove(&widget.id());
            if is_in_row {
                if old.is_some_and(|old| old.states != look.states) {
                    changes.in_rows.push(look.area.inflate(OUTSIDE, OUTSIDE));
                }
            } else if old != Some(look) {
                let both = old.into_iter().chain([look]);
                let both = both.map(|it| it.area.inflate(OUTSIDE, OUTSIDE));
                changes.outside_of_lists.extend(both);
            }
            now.insert(widget.id(), look);
            let is_in_row = is_in_row || widget.downcast::<KeyedListWidget>().is_some();
            next.extend(widget.children().into_iter().map(|it| (it, is_in_row)));
        }
        // What is left is not there anymore.
        let gone = self.known.values().filter(|it| !it.is_in_row);
        changes
            .outside_of_lists
            .extend(gone.map(|it| it.area.inflate(OUTSIDE, OUTSIDE)));
        self.known = now;
        changes
    }
}
