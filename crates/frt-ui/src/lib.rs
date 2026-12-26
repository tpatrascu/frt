//! Headless retained UI toolkit for FRT built on Masonry Core and Vello CPU.

pub mod host;
pub mod render;

pub use frt_app::Version;
pub use host::{HostConfig, HostSignal, HostStats, MasonryHost};
pub use parley::GenericFamily;
pub use render::{
    CpuLayerRenderer, DirtyRectTracker, LayerBuffer, PixelRect, RasterResult, RenderError,
    rasterize_root_layer, render_scene_reference,
};
