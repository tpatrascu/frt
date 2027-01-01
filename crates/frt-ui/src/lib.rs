//! Headless retained UI toolkit for FRT built on Masonry Core and Vello CPU.

mod access;
pub mod binding;
pub mod elements;
pub mod frame;
mod heard;
pub mod host;
pub mod layer;
pub mod list;
mod looks;
mod mapped;
pub mod pages;
pub mod paint;
pub mod remote;
pub mod render;

pub use binding::{
    Binding, BindingSource, BindingStats, BindingTable, BoundValue, CommandOutbox, FrameStateId,
    FrameStateStore, FrameValue, LiveQueryId, PropertyTarget, RowKeyId, TableLookup, ToRowKeyId,
    Value, WorkClass, apply_property_target,
};
pub use elements::{
    Badge, BuildCx, Button, Checkbox, Column, Element, External3D, External3DWidget, Label,
    RawWidget, RootWidget, Row, Selector, TextInput, When, WhenSlot, build_ui,
};
pub use frame::{
    CLICK_FRAME_HISTORY, CoalescingFrameSource, DEFAULT_BUNDLE_BUDGET, FrameDriver,
    FrameDriverStats, FrameError, FrameHitRow, FrameOutput, FrameSource, FrameTimings, GroupBundle,
    GroupBundlePart, RegisteredTable, TakeOutcome,
};
pub use frt_app::Version;
pub use heard::Received;
pub use host::{Font, HostConfig, HostSignal, HostStats, MasonryHost, Overlay};
pub use layer::{
    BufferSource, Layer, LayerCommit, LayerCompositor, LayerContent, LayerId, RgbaBufferId, Scroll,
};
pub use list::{
    KeyedList, KeyedListConfig, KeyedListStats, KeyedListWidget, RowKeyHandler, RowSlotBuilder,
    RowTextHandler, RowToggleHandler, ScrollAnchor,
};
pub use masonry::theme::BACKGROUND_COLOR;
pub use masonry_core::core::KeyboardEvent;
pub use masonry_core::core::keyboard::{Key, NamedKey};
pub use paint::{Mark, MarkPainter};
pub use parley::GenericFamily;
pub use remote::{PANE_VERSION, PaneError, Purpose, RemotePane};
pub use render::{
    CpuLayerRenderer, DirtyRectTracker, LayerBuffer, PixelMemory, PixelRect, RasterResult,
    RenderError, rasterize_root_layer, render_scene_reference,
};
