//! Dirty-rectangle tracking and clipped `vello_cpu` rasterization into persistent RGBA8 buffers.

use std::ops::DerefMut;

use imaging::filter::FilterEffectsRef;
use imaging::record::{Glyph, Scene, replay_transformed};
use imaging::{
    BlurredRoundedRect, ClipRef, Composite, ContextRef, FillRef, Filter, GeometryRef, GlyphRunRef,
    GroupRef, MaskMode, PaintSink, Painter, RgbaImage, StrokeRef,
};
use imaging_vello_cpu::VelloCpuRenderer;
use masonry_core::kurbo::{Affine, Rect, Shape};
use masonry_core::peniko::{BlendMode, Brush, Color, Fill, Style};
use vello_cpu::filter_effects::{EdgeMode, Filter as VelloFilter, FilterPrimitive};
use vello_cpu::kurbo::{BezPath, StrokeOpts, stroke};
use vello_cpu::{
    Glyph as VelloGlyph, Image as VelloImage, ImageSource, Mask as VelloMask, PaintType, Pixmap,
    PixmapMut, RasterizerSettings, RenderContext, RenderSettings, Resources, TargetInit,
};

/// Pixel-aligned integer rectangle within a layer buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl PixelRect {
    /// Width in pixels.
    pub const fn width(self) -> u32 {
        self.x1.saturating_sub(self.x0)
    }

    /// Height in pixels.
    pub const fn height(self) -> u32 {
        self.y1.saturating_sub(self.y0)
    }

    /// Pixel area (`width * height`).
    pub const fn area(self) -> u64 {
        self.width() as u64 * self.height() as u64
    }

    /// True if width or height is zero.
    pub const fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    /// Convert to a floating-point [`Rect`].
    pub fn to_rect(self) -> Rect {
        Rect::new(
            f64::from(self.x0),
            f64::from(self.y0),
            f64::from(self.x1),
            f64::from(self.y1),
        )
    }

    /// Snap a floating-point rect outward to pixel boundaries and clamp to `(width, height)`.
    pub fn from_rect_clamped(rect: Rect, width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let rect = rect.abs();
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return None;
        }
        let max_w = f64::from(width);
        let max_h = f64::from(height);
        let x0 = rect.x0.floor().clamp(0.0, max_w) as u32;
        let y0 = rect.y0.floor().clamp(0.0, max_h) as u32;
        let x1 = rect.x1.ceil().clamp(0.0, max_w) as u32;
        let y1 = rect.y1.ceil().clamp(0.0, max_h) as u32;
        let px = Self { x0, y0, x1, y1 };
        (!px.is_empty()).then_some(px)
    }

    /// True if `self` and `other` overlap or touch on an edge.
    fn overlaps_or_touches(self, other: Self) -> bool {
        self.x0 <= other.x1 && other.x0 <= self.x1 && self.y0 <= other.y1 && other.y0 <= self.y1
    }

    fn union(self, other: Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
}

/// Collects dirty widget rectangles in physical pixels, clamps them to layer bounds, and merges
/// overlapping or adjacent rectangles so each damaged pixel is rasterized at most once.
#[derive(Debug, Default, Clone)]
pub struct DirtyRectTracker {
    rects: Vec<PixelRect>,
    full: bool,
}

impl DirtyRectTracker {
    /// Create an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark the entire layer dirty.
    pub fn mark_full(&mut self) {
        self.full = true;
        self.rects.clear();
    }

    /// Mark a logical rectangle dirty (scaled by `scale_factor` and clamped to layer bounds).
    pub fn mark_logical_rect(
        &mut self,
        logical_rect: Rect,
        scale_factor: f64,
        layer_width: u32,
        layer_height: u32,
    ) {
        if self.full {
            return;
        }
        let scaled = Rect::new(
            logical_rect.x0 * scale_factor,
            logical_rect.y0 * scale_factor,
            logical_rect.x1 * scale_factor,
            logical_rect.y1 * scale_factor,
        );
        self.mark_physical_rect(scaled, layer_width, layer_height);
    }

    /// Mark a physical pixel rectangle dirty, expanding slightly (1 px) for antialiased edges
    /// and clamping to the layer bounds.
    pub fn mark_physical_rect(&mut self, rect: Rect, layer_width: u32, layer_height: u32) {
        if self.full {
            return;
        }
        let inflated = rect.inflate(1.0, 1.0);
        if let Some(px) = PixelRect::from_rect_clamped(inflated, layer_width, layer_height) {
            self.push_merged(px);
        }
    }

    /// Mark an exact integer pixel rectangle dirty (without inflation).
    pub fn mark_exact_pixel_rect(&mut self, rect: PixelRect, layer_width: u32, layer_height: u32) {
        if self.full {
            return;
        }
        let clamped = PixelRect {
            x0: rect.x0.min(layer_width),
            y0: rect.y0.min(layer_height),
            x1: rect.x1.min(layer_width),
            y1: rect.y1.min(layer_height),
        };
        if !clamped.is_empty() {
            self.push_merged(clamped);
        }
    }

    /// True if nothing is dirty.
    pub fn is_empty(&self) -> bool {
        !self.full && self.rects.is_empty()
    }

    /// True if the whole layer was marked dirty.
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// Clear all pending dirty rectangles.
    pub fn clear(&mut self) {
        self.full = false;
        self.rects.clear();
    }

    /// Drain dirty rectangles ready for rasterization.
    pub fn take(&mut self, layer_width: u32, layer_height: u32) -> Vec<PixelRect> {
        if self.full {
            self.full = false;
            self.rects.clear();
            if layer_width == 0 || layer_height == 0 {
                return Vec::new();
            }
            return vec![PixelRect {
                x0: 0,
                y0: 0,
                x1: layer_width,
                y1: layer_height,
            }];
        }
        std::mem::take(&mut self.rects)
    }

    fn push_merged(&mut self, mut candidate: PixelRect) {
        loop {
            let mut merged_any = false;
            let mut i = 0;
            while i < self.rects.len() {
                if candidate.overlaps_or_touches(self.rects[i]) {
                    candidate = candidate.union(self.rects[i]);
                    self.rects.swap_remove(i);
                    merged_any = true;
                } else {
                    i += 1;
                }
            }
            if !merged_any {
                break;
            }
        }
        self.rects.push(candidate);
    }
}

/// Persistent RGBA8 (unpremultiplied) pixel buffer backing a single UI layer.
pub struct LayerBuffer {
    width: u32,
    height: u32,
    pixels: PixelMemory,
    initialized: bool,
    premultiplied: bool,
}

/// Four bytes for each pixel, either in the app or shared with the UI service.
pub type PixelMemory = Box<dyn DerefMut<Target = [u8]>>;

impl std::fmt::Debug for LayerBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LayerBuffer({} x {})", self.width, self.height)
    }
}

impl LayerBuffer {
    /// Allocate a new uninitialized RGBA8 buffer of `width × height`.
    pub fn new(width: u32, height: u32) -> Self {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .expect("layer buffer byte size overflow");
        Self {
            width,
            height,
            pixels: Box::new(vec![0; len]),
            initialized: false,
            premultiplied: false,
        }
    }

    /// A buffer in memory that the desktop reads, so its colours are multiplied by their opacity.
    /// `None` if the memory has another size.
    pub fn shared(width: u32, height: u32, pixels: PixelMemory) -> Option<Self> {
        let bytes = u64::from(width) * u64::from(height) * 4;
        (pixels.len() as u64 == bytes).then_some(Self {
            width,
            height,
            pixels,
            initialized: false,
            premultiplied: true,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub(crate) fn mark_initialized(&mut self) {
        self.initialized = true;
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// Read the RGBA8 pixel at `(x, y)`.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ]
    }

    fn blit_from_slice(&mut self, src: &[u8], src_w: u32, src_h: u32, dst_x: u32, dst_y: u32) {
        let row_bytes = src_w as usize * 4;
        let dst_w = self.width as usize;
        for row in 0..src_h as usize {
            let src_start = row * row_bytes;
            let dst_start = ((dst_y as usize + row) * dst_w + dst_x as usize) * 4;
            self.pixels[dst_start..dst_start + row_bytes]
                .copy_from_slice(&src[src_start..src_start + row_bytes]);
        }
    }
}

/// Result of rasterizing a scene into a [`LayerBuffer`].
#[derive(Debug, Clone, PartialEq)]
pub struct RasterResult {
    /// Physical pixel rectangles actually updated in the layer buffer.
    pub changed_areas: Vec<Rect>,
    /// Total number of pixels rasterized (`sum` of `width * height` of dirty tiles).
    pub rasterized_pixels: u64,
    /// True if a full-layer rasterization ran (first frame, resize, or full invalidation).
    pub full_redraw: bool,
}

/// Errors produced during CPU layer rasterization.
#[derive(Debug)]
pub enum RenderError {
    /// There is no memory for another buffer.
    NoBuffer,
    /// Error from `imaging_vello_cpu`.
    Backend(imaging_vello_cpu::Error),
    /// Unsupported feature or unbalanced scene command.
    Internal(&'static str),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backend(err) => std::fmt::Display::fmt(err, f),
            Self::NoBuffer => f.write_str("there is no memory for the picture"),
            Self::Internal(msg) => write!(f, "CPU layer renderer error: {msg}"),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<imaging_vello_cpu::Error> for RenderError {
    fn from(err: imaging_vello_cpu::Error) -> Self {
        Self::Backend(err)
    }
}

/// CPU rasterizer on `vello_cpu` that keeps a single [`RenderContext`] and persistent
/// [`Resources`] per layer and rasterizes only dirty rectangles using `RasterizerSettings::offset`
/// + per-command viewport culling, giving pixel-for-pixel identical results to full redraws.
pub struct CpuLayerRenderer {
    ctx: Option<RenderContext>,
    ctx_size: (u16, u16),
    resources: Resources,
    scratch: Vec<u8>,
    glyph_scratch: Vec<Glyph>,
    vello_glyph_scratch: Vec<VelloGlyph>,
    tolerance: f64,
    clear_color: Option<Color>,
}

impl Default for CpuLayerRenderer {
    fn default() -> Self {
        Self::new(None)
    }
}

impl CpuLayerRenderer {
    /// Create a renderer with an optional opaque background clear color.
    pub fn new(clear_color: Option<Color>) -> Self {
        Self {
            ctx: None,
            ctx_size: (0, 0),
            resources: Resources::new(),
            scratch: Vec::new(),
            glyph_scratch: Vec::with_capacity(128),
            vello_glyph_scratch: Vec::with_capacity(128),
            tolerance: 0.1,
            clear_color,
        }
    }

    /// Change the background clear color.
    pub fn set_clear_color(&mut self, clear_color: Option<Color>) {
        self.clear_color = clear_color;
    }

    /// Return the configured background clear color.
    pub fn clear_color(&self) -> Option<Color> {
        self.clear_color
    }

    /// Render the entire `scene` into `buffer`, replacing every pixel.
    pub fn render_full(
        &mut self,
        scene: &Scene,
        scene_transform: Affine,
        buffer: &mut LayerBuffer,
    ) -> Result<RasterResult, RenderError> {
        let w = buffer.width();
        let h = buffer.height();
        if w == 0 || h == 0 {
            buffer.initialized = true;
            return Ok(RasterResult {
                changed_areas: Vec::new(),
                rasterized_pixels: 0,
                full_redraw: true,
            });
        }
        let w16 = u16::try_from(w).map_err(|_| RenderError::Internal("layer width exceeds u16"))?;
        let h16 =
            u16::try_from(h).map_err(|_| RenderError::Internal("layer height exceeds u16"))?;

        self.ensure_context(w16, h16);
        let bounds = Rect::new(0.0, 0.0, f64::from(w), f64::from(h));
        self.record_scene_culled(scene, scene_transform, None, bounds)?;

        let ctx = self.ctx.as_mut().expect("context initialized");
        ctx.flush();
        let target_init = TargetInit::Clear(self.clear_color.unwrap_or(Color::TRANSPARENT));
        ctx.render_with(
            PixmapMut::new(w16, h16, buffer.pixels_mut())
                .ok_or(RenderError::Internal("buffer size mismatch"))?,
            &mut self.resources,
            RasterizerSettings {
                target_init,
                offset: (0, 0),
                ..Default::default()
            },
        );
        if !buffer.premultiplied {
            unpremultiply_rgba8_in_place(buffer.pixels_mut());
        }
        buffer.initialized = true;

        Ok(RasterResult {
            changed_areas: vec![bounds],
            rasterized_pixels: u64::from(w) * u64::from(h),
            full_redraw: true,
        })
    }

    /// Render only `dirty_rects` into `buffer`.
    ///
    /// If `buffer` has not been initialized yet (first draw or after resize), automatically
    /// falls back to [`Self::render_full`].
    pub fn render_dirty(
        &mut self,
        scene: &Scene,
        scene_transform: Affine,
        dirty_rects: &[PixelRect],
        buffer: &mut LayerBuffer,
    ) -> Result<RasterResult, RenderError> {
        self.render_parts(scene, scene_transform, None, dirty_rects, buffer)
    }

    /// The same, but only what is in a list, and also what is outside of its visible part. In pixels of
    /// the buffer, that part is `list`.
    pub(crate) fn render_list(
        &mut self,
        scene: &Scene,
        scene_transform: Affine,
        list: Rect,
        dirty_rects: &[PixelRect],
        buffer: &mut LayerBuffer,
    ) -> Result<RasterResult, RenderError> {
        self.render_parts(scene, scene_transform, Some(list), dirty_rects, buffer)
    }

    fn render_parts(
        &mut self,
        scene: &Scene,
        scene_transform: Affine,
        list: Option<Rect>,
        dirty_rects: &[PixelRect],
        buffer: &mut LayerBuffer,
    ) -> Result<RasterResult, RenderError> {
        let w = buffer.width();
        let h = buffer.height();
        if w == 0 || h == 0 {
            buffer.initialized = true;
            return Ok(RasterResult {
                changed_areas: Vec::new(),
                rasterized_pixels: 0,
                full_redraw: false,
            });
        }

        if !buffer.initialized {
            return self.render_full(scene, scene_transform, buffer);
        }

        if dirty_rects.is_empty() {
            return Ok(RasterResult {
                changed_areas: Vec::new(),
                rasterized_pixels: 0,
                full_redraw: false,
            });
        }

        if list.is_none()
            && dirty_rects.len() == 1
            && dirty_rects[0].x0 == 0
            && dirty_rects[0].y0 == 0
            && dirty_rects[0].x1 == w
            && dirty_rects[0].y1 == h
        {
            return self.render_full(scene, scene_transform, buffer);
        }

        // Size the persistent RenderContext to cover the dirty bounds without inflating it to
        // a 3-screen scrollable buffer's full allocated height when only the visible viewport is
        // drawn. Grow monotonically so we never reallocate the context across frames.
        let mut req_w = 1u32;
        let mut req_h = 1u32;
        for &px in dirty_rects {
            req_w = req_w.max(px.x1.min(w));
            req_h = req_h.max(px.y1.min(h));
        }
        let w16 = u16::try_from(req_w)
            .map_err(|_| RenderError::Internal("dirty rect width exceeds u16"))?;
        let h16 = u16::try_from(req_h)
            .map_err(|_| RenderError::Internal("dirty rect height exceeds u16"))?;
        self.ensure_context_at_least(w16, h16);

        let target_init = TargetInit::Clear(self.clear_color.unwrap_or(Color::TRANSPARENT));
        let mut changed_areas = Vec::with_capacity(dirty_rects.len());
        let mut rasterized_pixels = 0u64;

        for &px in dirty_rects {
            let clamped = PixelRect {
                x0: px.x0.min(w),
                y0: px.y0.min(h),
                x1: px.x1.min(w),
                y1: px.y1.min(h),
            };
            if clamped.is_empty() {
                continue;
            }
            let rw = clamped.width();
            let rh = clamped.height();
            let rw16 = u16::try_from(rw)
                .map_err(|_| RenderError::Internal("dirty rect width overflow"))?;
            let rh16 = u16::try_from(rh)
                .map_err(|_| RenderError::Internal("dirty rect height overflow"))?;

            // Record only commands intersecting `clamped`, keeping their exact layer coordinates
            // so path flattening and glyph AA match a full-layer render bit-for-bit.
            self.record_scene_culled(scene, scene_transform, list, clamped.to_rect())?;

            let byte_len = usize::from(rw16) * usize::from(rh16) * 4;
            self.scratch.resize(byte_len, 0);

            let ctx = self.ctx.as_mut().expect("context initialized");
            ctx.flush();
            ctx.render_with(
                PixmapMut::new(rw16, rh16, &mut self.scratch[..byte_len])
                    .ok_or(RenderError::Internal("scratch buffer mismatch"))?,
                &mut self.resources,
                RasterizerSettings {
                    target_init,
                    offset: (-(clamped.x0 as i32), -(clamped.y0 as i32)),
                    ..Default::default()
                },
            );
            if !buffer.premultiplied {
                unpremultiply_rgba8_in_place(&mut self.scratch[..byte_len]);
            }
            buffer.blit_from_slice(&self.scratch[..byte_len], rw, rh, clamped.x0, clamped.y0);

            rasterized_pixels += clamped.area();
            changed_areas.push(clamped.to_rect());
        }

        Ok(RasterResult {
            changed_areas,
            rasterized_pixels,
            full_redraw: false,
        })
    }

    fn ensure_context(&mut self, width: u16, height: u16) {
        if self.ctx.is_none() || self.ctx_size != (width, height) {
            self.ctx = Some(RenderContext::new_with(
                width,
                height,
                RenderSettings::default(),
            ));
            self.ctx_size = (width, height);
        }
    }

    fn ensure_context_at_least(&mut self, min_width: u16, min_height: u16) {
        if self.ctx.is_none() || self.ctx_size.0 < min_width || self.ctx_size.1 < min_height {
            let w = self.ctx_size.0.max(min_width);
            let h = self.ctx_size.1.max(min_height);
            self.ctx = Some(RenderContext::new_with(w, h, RenderSettings::default()));
            self.ctx_size = (w, h);
        }
    }

    fn record_scene_culled(
        &mut self,
        scene: &Scene,
        scene_transform: Affine,
        list: Option<Rect>,
        cull_rect: Rect,
    ) -> Result<(), RenderError> {
        let ctx = self.ctx.as_mut().expect("context initialized");
        ctx.reset();
        let (width, height) = self.ctx_size;
        let mut backend = VelloSink {
            ctx,
            resources: &mut self.resources,
            vello_glyphs: &mut self.vello_glyph_scratch,
            width,
            height,
            tolerance: self.tolerance,
            error: None,
            clip_depth: 0,
            group_layers: Vec::new(),
        };
        let mut sink = CullingSink::new(&mut backend, cull_rect, &mut self.glyph_scratch);
        match list {
            None => replay_transformed(scene, &mut sink, scene_transform),
            Some(list) => {
                let mut sink = ListSink::new(&mut sink, list, cull_rect);
                replay_transformed(scene, &mut sink, scene_transform);
            }
        }
        if let Some(err) = backend.error.take() {
            return Err(err);
        }
        if backend.clip_depth != 0 {
            return Err(RenderError::Internal("unbalanced clip stack"));
        }
        if !backend.group_layers.is_empty() {
            return Err(RenderError::Internal("unbalanced group stack"));
        }
        Ok(())
    }
}

/// Render a full scene using `imaging_vello_cpu::VelloCpuRenderer` as a reference backend.
pub fn render_scene_reference(
    scene: &Scene,
    width: u16,
    height: u16,
    clear_color: Option<Color>,
) -> Result<RgbaImage, RenderError> {
    let mut renderer = VelloCpuRenderer::new(width, height);
    if let Some(bg) = clear_color {
        let mut painter = Painter::new(&mut renderer);
        painter.fill_rect(Rect::new(0.0, 0.0, f64::from(width), f64::from(height)), bg);
    }
    replay_transformed(scene, &mut renderer, Affine::IDENTITY);
    Ok(renderer.finish()?)
}

/// Direct `PaintSink` adapter targeting a borrowed `vello_cpu::RenderContext` + `Resources`.
struct VelloSink<'a> {
    ctx: &'a mut RenderContext,
    resources: &'a mut Resources,
    vello_glyphs: &'a mut Vec<VelloGlyph>,
    width: u16,
    height: u16,
    tolerance: f64,
    error: Option<RenderError>,
    clip_depth: u32,
    group_layers: Vec<usize>,
}

impl VelloSink<'_> {
    fn set_error_once(&mut self, err: RenderError) {
        if self.error.is_none() {
            self.error = Some(err);
        }
    }

    fn brush_to_paint(
        &mut self,
        brush: imaging::BrushRef<'_>,
        composite: Composite,
    ) -> Option<PaintType> {
        let Some(brush) = brush.as_raster() else {
            self.set_error_once(RenderError::Internal("unsupported external image brush"));
            return None;
        };
        let brush = brush.to_owned().multiply_alpha(composite.alpha);
        let paint: PaintType = match brush {
            Brush::Solid(c) => Brush::Solid(c),
            Brush::Gradient(g) => Brush::Gradient(g),
            Brush::Image(image) => Brush::Image(VelloImage {
                image: ImageSource::from_peniko_image_data(&image.image),
                sampler: image.sampler,
            }),
        };
        Some(paint)
    }

    fn geometry_to_path(&self, geom: GeometryRef<'_>) -> BezPath {
        match geom {
            GeometryRef::Rect(r) => r.to_path(self.tolerance),
            GeometryRef::RoundedRect(rr) => rr.to_path(self.tolerance),
            GeometryRef::Path(p) => p.clone(),
            GeometryRef::OwnedPath(p) => p,
        }
    }

    fn clip_to_path(&self, clip: ClipRef<'_>) -> (Affine, BezPath, Fill) {
        match clip {
            ClipRef::Fill {
                transform,
                shape,
                fill_rule,
            } => (transform, self.geometry_to_path(shape), fill_rule),
            ClipRef::Stroke {
                transform,
                shape,
                stroke: style,
            } => {
                let path = self.geometry_to_path(shape);
                let outline = stroke(path.iter(), style, &StrokeOpts::default(), self.tolerance);
                (transform, outline, Fill::NonZero)
            }
        }
    }

    fn render_mask(
        &mut self,
        scene: &Scene,
        mode: MaskMode,
        transform: Affine,
    ) -> Option<VelloMask> {
        let mut mask_ctx =
            RenderContext::new_with(self.width, self.height, RenderSettings::default());
        let mut mask_resources = Resources::new();
        let mut mask_glyphs = Vec::new();
        let mut mask_sink = VelloSink {
            ctx: &mut mask_ctx,
            resources: &mut mask_resources,
            vello_glyphs: &mut mask_glyphs,
            width: self.width,
            height: self.height,
            tolerance: self.tolerance,
            error: None,
            clip_depth: 0,
            group_layers: Vec::new(),
        };
        replay_transformed(scene, &mut mask_sink, transform);
        if let Some(err) = mask_sink.error.take() {
            self.set_error_once(err);
            return None;
        }
        let mut pixmap = Pixmap::new(self.width, self.height);
        mask_ctx.flush();
        mask_ctx.render(&mut pixmap, &mut mask_resources);
        Some(match mode {
            MaskMode::Alpha => VelloMask::new_alpha(&pixmap),
            MaskMode::Luminance => VelloMask::new_luminance(&pixmap),
        })
    }
}

impl PaintSink for VelloSink<'_> {
    fn push_clip(&mut self, clip: ClipRef<'_>) {
        if self.error.is_some() {
            return;
        }
        let (xf, path, fill_rule) = self.clip_to_path(clip);
        self.ctx.set_transform(xf);
        self.ctx.set_fill_rule(fill_rule);
        self.ctx.push_clip_path(&path);
        self.clip_depth += 1;
    }

    fn pop_clip(&mut self) {
        if self.error.is_some() {
            return;
        }
        if self.clip_depth == 0 {
            self.set_error_once(RenderError::Internal("pop_clip underflow"));
            return;
        }
        self.ctx.pop_clip();
        self.clip_depth -= 1;
    }

    fn push_group(&mut self, group: GroupRef<'_>) {
        if self.error.is_some() {
            return;
        }
        let FilterEffectsRef::Chain(filters) = group.filters else {
            self.set_error_once(RenderError::Internal("unsupported filter graph"));
            return;
        };
        let filters = match filters
            .iter()
            .copied()
            .map(|filter| {
                filter
                    .in_device_space(group.filter_transform)
                    .ok_or(RenderError::Internal("unsupported filter transform"))
                    .and_then(filter_to_vello)
            })
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(filters) => filters,
            Err(err) => {
                self.set_error_once(err);
                return;
            }
        };
        let (clip_path, clip_transform) = match group.clip {
            None => (None, Affine::IDENTITY),
            Some(clip) => {
                let (xf, path, fill_rule) = self.clip_to_path(clip);
                self.ctx.set_fill_rule(fill_rule);
                (Some(path), xf)
            }
        };
        self.ctx.set_transform(clip_transform);
        let blend: Option<BlendMode> = Some(group.composite.blend);
        let opacity: Option<f32> = Some(group.composite.alpha);
        let mask = group
            .mask
            .and_then(|mask| self.render_mask(mask.mask.scene, mask.mask.mode, mask.transform));
        self.ctx
            .push_layer(clip_path.as_ref(), blend, opacity, mask, None);
        self.ctx.set_transform(Affine::IDENTITY);
        let filter_layers = filters.len();
        for filter in filters.into_iter().rev() {
            let flood = matches!(filter.graph.primitives[0], FilterPrimitive::Flood { .. });
            self.ctx.push_filter_layer(filter);
            if flood {
                self.ctx.set_fill_rule(Fill::NonZero);
                self.ctx.set_blend_mode(BlendMode::default());
                self.ctx.set_paint_transform(Affine::IDENTITY);
                self.ctx.set_paint(Brush::Solid(Color::WHITE));
                self.ctx.fill_rect(&Rect::new(
                    0.0,
                    0.0,
                    f64::from(self.width),
                    f64::from(self.height),
                ));
            }
        }
        self.group_layers.push(filter_layers);
    }

    fn pop_group(&mut self) {
        if self.error.is_some() {
            return;
        }
        let Some(filter_layers) = self.group_layers.pop() else {
            self.set_error_once(RenderError::Internal("pop_group underflow"));
            return;
        };
        for _ in 0..filter_layers {
            self.ctx.pop_layer();
        }
        self.ctx.pop_layer();
    }

    fn fill(&mut self, draw: FillRef<'_>) {
        if self.error.is_some() {
            return;
        }
        let Some(paint) = self.brush_to_paint(draw.brush, draw.composite) else {
            return;
        };
        self.ctx.set_transform(draw.transform);
        self.ctx.set_fill_rule(draw.fill_rule);
        self.ctx
            .set_paint_transform(draw.brush_transform.unwrap_or(Affine::IDENTITY));
        self.ctx.set_blend_mode(draw.composite.blend);
        self.ctx.set_paint(paint);

        match draw.shape {
            GeometryRef::Rect(r) => self.ctx.fill_rect(&r),
            GeometryRef::RoundedRect(rr) => {
                let path = rr.to_path(self.tolerance);
                self.ctx.fill_path(&path);
            }
            GeometryRef::Path(p) => self.ctx.fill_path(p),
            GeometryRef::OwnedPath(p) => self.ctx.fill_path(&p),
        }
    }

    fn stroke(&mut self, draw: StrokeRef<'_>) {
        if self.error.is_some() {
            return;
        }
        let Some(paint) = self.brush_to_paint(draw.brush, draw.composite) else {
            return;
        };
        self.ctx.set_transform(draw.transform);
        self.ctx.set_stroke(draw.stroke.clone());
        self.ctx
            .set_paint_transform(draw.brush_transform.unwrap_or(Affine::IDENTITY));
        self.ctx.set_blend_mode(draw.composite.blend);
        self.ctx.set_paint(paint);

        match draw.shape {
            GeometryRef::Rect(r) => self.ctx.stroke_rect(&r),
            GeometryRef::RoundedRect(rr) => {
                let path = rr.to_path(self.tolerance);
                self.ctx.stroke_path(&path);
            }
            GeometryRef::Path(p) => self.ctx.stroke_path(p),
            GeometryRef::OwnedPath(p) => self.ctx.stroke_path(&p),
        }
    }

    fn glyph_run(&mut self, glyph_run: GlyphRunRef<'_>, glyphs: &mut dyn Iterator<Item = Glyph>) {
        if self.error.is_some() {
            return;
        }
        let Some(paint) = self.brush_to_paint(glyph_run.brush, glyph_run.composite) else {
            return;
        };
        self.ctx.set_transform(glyph_run.transform);
        self.ctx
            .set_paint_transform(glyph_run.brush_transform.unwrap_or(Affine::IDENTITY));
        self.ctx.set_paint(paint);
        self.ctx.set_blend_mode(glyph_run.composite.blend);

        self.vello_glyphs.clear();
        self.vello_glyphs.extend(glyphs.map(|glyph| VelloGlyph {
            id: glyph.id,
            x: glyph.x,
            y: glyph.y,
        }));

        let result = match glyph_run.style {
            Style::Fill(fill_rule) => {
                self.ctx.set_fill_rule(*fill_rule);
                let builder = self
                    .ctx
                    .glyph_run(self.resources, glyph_run.font)
                    .atlas_cache(true)
                    .font_size(glyph_run.font_size)
                    .hint(glyph_run.hint)
                    .normalized_coords(glyph_run.normalized_coords);
                let builder = if let Some(transform) = glyph_run.glyph_transform {
                    builder.glyph_transform(transform)
                } else {
                    builder
                };
                builder.fill_glyphs(self.vello_glyphs.iter().copied())
            }
            Style::Stroke(stroke) => {
                self.ctx.set_stroke(stroke.clone());
                let builder = self
                    .ctx
                    .glyph_run(self.resources, glyph_run.font)
                    .atlas_cache(true)
                    .font_size(glyph_run.font_size)
                    .hint(glyph_run.hint)
                    .normalized_coords(glyph_run.normalized_coords);
                let builder = if let Some(transform) = glyph_run.glyph_transform {
                    builder.glyph_transform(transform)
                } else {
                    builder
                };
                builder.stroke_glyphs(self.vello_glyphs.iter().copied())
            }
        };
        if result.is_err() {
            self.set_error_once(RenderError::Internal("glyph rendering failed"));
        }
    }

    fn blurred_rounded_rect(&mut self, draw: BlurredRoundedRect) {
        if self.error.is_some() {
            return;
        }
        self.ctx.set_transform(draw.transform);
        self.ctx
            .set_paint(draw.color.multiply_alpha(draw.composite.alpha));
        self.ctx.set_blend_mode(draw.composite.blend);
        self.ctx
            .fill_blurred_rounded_rect(&draw.rect, draw.radius as f32, draw.std_dev as f32);
    }
}

fn filter_to_vello(filter: Filter) -> Result<VelloFilter, RenderError> {
    let primitive = match filter {
        Filter::Flood { color } => FilterPrimitive::Flood { color },
        Filter::Blur {
            std_deviation_x,
            std_deviation_y,
        } => {
            let (sigma_x, sigma_y) = (std_deviation_x as f32, std_deviation_y as f32);
            if !(sigma_x * sigma_x).is_finite() || !(sigma_y * sigma_y).is_finite() {
                return Err(RenderError::Internal("invalid blur sigma"));
            }
            FilterPrimitive::GaussianBlur {
                std_deviation_x: sigma_x,
                std_deviation_y: sigma_y,
                edge_mode: EdgeMode::None,
            }
        }
        Filter::DropShadow {
            dx,
            dy,
            std_deviation_x,
            std_deviation_y,
            color,
        } => {
            let (sigma_x, sigma_y) = (std_deviation_x as f32, std_deviation_y as f32);
            if sigma_x != sigma_y || !(sigma_x * sigma_x).is_finite() {
                return Err(RenderError::Internal("invalid drop shadow sigma"));
            }
            let (dx, dy) = (dx as f32, dy as f32);
            if !dx.is_finite() || !dy.is_finite() {
                return Err(RenderError::Internal("invalid drop shadow offset"));
            }
            FilterPrimitive::DropShadow {
                dx,
                dy,
                std_deviation: sigma_x,
                color,
                edge_mode: EdgeMode::None,
            }
        }
        Filter::Offset { dx, dy } => {
            let (dx, dy) = (dx as f32, dy as f32);
            if !dx.is_finite() || !dy.is_finite() {
                return Err(RenderError::Internal("invalid offset filter"));
            }
            FilterPrimitive::Offset { dx, dy }
        }
    };
    Ok(VelloFilter::from_primitive(primitive))
}

fn unpremultiply_rgba8_in_place(bytes: &mut [u8]) {
    let (pixels, _) = bytes.as_chunks_mut::<4>();
    for rgba in pixels {
        let alpha = rgba[3];
        if alpha == 0 || alpha == u8::MAX {
            continue;
        }
        rgba[0] = unpremultiply_channel(rgba[0], alpha);
        rgba[1] = unpremultiply_channel(rgba[1], alpha);
        rgba[2] = unpremultiply_channel(rgba[2], alpha);
    }
}

fn unpremultiply_channel(channel: u8, alpha: u8) -> u8 {
    let value = (u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha);
    value.min(u32::from(u8::MAX)) as u8
}

/// Thin `PaintSink` wrapper that drops draw commands whose conservative transformed bounding box
/// cannot intersect the active dirty rect (when outside isolated filter/mask groups), and skips
/// redundant axis-aligned clip rects that completely contain the dirty rect.
struct CullingSink<'a, S: PaintSink> {
    inner: &'a mut S,
    cull_bounds: Rect,
    group_depth: u32,
    /// Tracks for each pushed clip whether it was actually forwarded to `inner`.
    clip_forwarded: Vec<bool>,
    /// Depth inside a clip whose bounds do not intersect `cull_bounds` at all.
    disjoint_clip_depth: u32,
    glyph_scratch: &'a mut Vec<Glyph>,
}

impl<'a, S: PaintSink> CullingSink<'a, S> {
    fn new(inner: &'a mut S, dirty_rect: Rect, glyph_scratch: &'a mut Vec<Glyph>) -> Self {
        Self {
            inner,
            cull_bounds: dirty_rect.inflate(2.0, 2.0),
            group_depth: 0,
            clip_forwarded: Vec::with_capacity(8),
            disjoint_clip_depth: 0,
            glyph_scratch,
        }
    }

    fn intersects(&self, rect: Rect) -> bool {
        let r = rect.abs();
        r.x0 <= self.cull_bounds.x1
            && r.x1 >= self.cull_bounds.x0
            && r.y0 <= self.cull_bounds.y1
            && r.y1 >= self.cull_bounds.y0
    }

    fn contains_cull_bounds(&self, rect: Rect) -> bool {
        let r = rect.abs();
        r.x0 <= self.cull_bounds.x0
            && r.x1 >= self.cull_bounds.x1
            && r.y0 <= self.cull_bounds.y0
            && r.y1 >= self.cull_bounds.y1
    }

    fn geometry_bounds(shape: &GeometryRef<'_>) -> Rect {
        match shape {
            GeometryRef::Rect(r) => r.abs(),
            GeometryRef::RoundedRect(rr) => rr.rect().abs(),
            GeometryRef::Path(p) => p.bounding_box(),
            GeometryRef::OwnedPath(p) => p.bounding_box(),
        }
    }
}

impl<S: PaintSink> PaintSink for CullingSink<'_, S> {
    fn push_context(&mut self, context: ContextRef<'_>) {
        self.inner.push_context(context);
    }

    fn pop_context(&mut self) {
        self.inner.pop_context();
    }

    fn push_clip(&mut self, clip: ClipRef<'_>) {
        if self.disjoint_clip_depth > 0 {
            self.disjoint_clip_depth += 1;
            self.clip_forwarded.push(false);
            return;
        }
        if self.group_depth == 0
            && let ClipRef::Fill {
                transform,
                shape: GeometryRef::Rect(r),
                fill_rule: Fill::NonZero,
            } = clip
        {
            let c = transform.as_coeffs();
            let axis_aligned = c[1].abs() < 1e-9 && c[2].abs() < 1e-9;
            if axis_aligned {
                let bbox = transform.transform_rect_bbox(r.abs());
                if !self.intersects(bbox) {
                    self.disjoint_clip_depth = 1;
                    self.clip_forwarded.push(false);
                    return;
                }
                if self.contains_cull_bounds(bbox) {
                    self.clip_forwarded.push(false);
                    return;
                }
            }
        }
        self.clip_forwarded.push(true);
        self.inner.push_clip(clip);
    }

    fn pop_clip(&mut self) {
        if self.disjoint_clip_depth > 0 {
            self.disjoint_clip_depth -= 1;
            let _ = self.clip_forwarded.pop();
            return;
        }
        if self.clip_forwarded.pop().unwrap_or(true) {
            self.inner.pop_clip();
        }
    }

    fn push_group(&mut self, group: GroupRef<'_>) {
        self.group_depth += 1;
        self.inner.push_group(group);
    }

    fn pop_group(&mut self) {
        self.group_depth = self.group_depth.saturating_sub(1);
        self.inner.pop_group();
    }

    fn fill(&mut self, draw: FillRef<'_>) {
        if self.disjoint_clip_depth > 0 {
            return;
        }
        if self.group_depth == 0 {
            let bbox = draw
                .transform
                .transform_rect_bbox(Self::geometry_bounds(&draw.shape));
            if !self.intersects(bbox) {
                return;
            }
        }
        self.inner.fill(draw);
    }

    fn stroke(&mut self, draw: StrokeRef<'_>) {
        if self.disjoint_clip_depth > 0 {
            return;
        }
        if self.group_depth == 0 {
            let local = Self::geometry_bounds(&draw.shape);
            let pad = draw.stroke.width.max(1.0) * draw.stroke.miter_limit.max(1.0);
            let bbox = draw.transform.transform_rect_bbox(local.inflate(pad, pad));
            if !self.intersects(bbox) {
                return;
            }
        }
        self.inner.stroke(draw);
    }

    fn glyph_run(&mut self, draw: GlyphRunRef<'_>, glyphs: &mut dyn Iterator<Item = Glyph>) {
        if self.disjoint_clip_depth > 0 {
            return;
        }
        if self.group_depth > 0 {
            self.inner.glyph_run(draw, glyphs);
            return;
        }
        self.glyph_scratch.clear();
        self.glyph_scratch.extend(glyphs);
        if self.glyph_scratch.is_empty() {
            return;
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for g in self.glyph_scratch.iter() {
            let x = f64::from(g.x);
            let y = f64::from(g.y);
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        // Glyph y coordinates are baseline positions: ascenders rise ~1.15× font_size above
        // baseline and descenders extend ~0.45× font_size below baseline.
        let fs = f64::from(draw.font_size).max(8.0);
        let emb_x = draw.font_embolden.x.abs();
        let emb_y = draw.font_embolden.y.abs();
        let local = Rect::new(
            min_x - fs * 0.5 - emb_x,
            min_y - fs * 1.2 - emb_y,
            max_x + fs * 1.25 + emb_x,
            max_y + fs * 0.55 + emb_y,
        );
        let transform = match draw.glyph_transform {
            Some(gt) => draw.transform * gt,
            None => draw.transform,
        };
        let bbox = transform.transform_rect_bbox(local);
        if !self.intersects(bbox) {
            return;
        }
        let mut iter = self.glyph_scratch.iter().copied();
        self.inner.glyph_run(draw, &mut iter);
    }

    fn blurred_rounded_rect(&mut self, draw: BlurredRoundedRect) {
        if self.disjoint_clip_depth > 0 {
            return;
        }
        if self.group_depth == 0 {
            let pad = (draw.std_dev * 3.5).max(2.0);
            let bbox = draw
                .transform
                .transform_rect_bbox(draw.rect.abs().inflate(pad, pad));
            if !self.intersects(bbox) {
                return;
            }
        }
        self.inner.blurred_rounded_rect(draw);
    }
}

/// Lets only through what is in a list, which it knows by its clip, and leaves that clip out. So rows are
/// drawn before they are visible.
struct ListSink<'a, S: PaintSink> {
    inner: &'a mut S,
    list: Rect,
    /// Large enough for whatever is drawn now.
    all: Rect,
    /// For each clip and group, whether it was let through.
    clips: Vec<bool>,
    groups: Vec<bool>,
    /// How many clips there are up to that of the list. Zero outside of it.
    inside: usize,
}

impl<'a, S: PaintSink> ListSink<'a, S> {
    fn new(inner: &'a mut S, list: Rect, drawn: Rect) -> Self {
        Self {
            inner,
            list,
            all: drawn.inflate(8.0, 8.0),
            clips: Vec::new(),
            groups: Vec::new(),
            inside: 0,
        }
    }

    fn is_list(&self, clip: &ClipRef<'_>) -> bool {
        let ClipRef::Fill {
            transform, shape, ..
        } = clip
        else {
            return false;
        };
        let place = transform.transform_rect_bbox(CullingSink::<S>::geometry_bounds(shape));
        // An element beside others can have a part of a point as its width. Masonry rounds its place to
        // whole ones, but not its clip.
        let rounding = transform.as_coeffs()[0].abs();
        let list = self.list;
        [
            place.x0 - list.x0,
            place.y0 - list.y0,
            place.x1 - list.x1,
            place.y1 - list.y1,
        ]
        .iter()
        .all(|far| far.abs() <= rounding)
    }
}

impl<S: PaintSink> PaintSink for ListSink<'_, S> {
    fn push_context(&mut self, context: ContextRef<'_>) {
        self.inner.push_context(context);
    }

    fn pop_context(&mut self) {
        self.inner.pop_context();
    }

    fn push_clip(&mut self, clip: ClipRef<'_>) {
        let is_list = self.is_list(&clip);
        let passes = self.inside > 0 && !is_list;
        self.clips.push(passes);
        if is_list && self.inside == 0 {
            self.inside = self.clips.len();
        }
        if passes {
            self.inner.push_clip(clip);
        }
    }

    fn pop_clip(&mut self) {
        if self.clips.len() == self.inside {
            self.inside = 0;
        }
        if self.clips.pop().unwrap_or(false) {
            self.inner.pop_clip();
        }
    }

    fn push_group(&mut self, group: GroupRef<'_>) {
        self.groups.push(self.inside > 0);
        if self.inside > 0 {
            self.inner.push_group(group);
        }
    }

    fn pop_group(&mut self) {
        if self.groups.pop().unwrap_or(false) {
            self.inner.pop_group();
        }
    }

    fn fill(&mut self, mut draw: FillRef<'_>) {
        if self.inside == 0 {
            // A colour behind the whole list is also behind the rows that are not visible yet.
            let place = draw
                .transform
                .transform_rect_bbox(CullingSink::<S>::geometry_bounds(&draw.shape));
            let is_plain = matches!(draw.brush.as_raster(), Some(Brush::Solid(_)))
                && matches!(draw.shape, GeometryRef::Rect(_));
            let list = self.list.inflate(-0.05, -0.05);
            if !is_plain || place.union(list) != place {
                return;
            }
            draw.transform = Affine::IDENTITY;
            draw.shape = GeometryRef::Rect(self.all);
        }
        self.inner.fill(draw);
    }

    fn stroke(&mut self, draw: StrokeRef<'_>) {
        if self.inside > 0 {
            self.inner.stroke(draw);
        }
    }

    fn glyph_run(&mut self, draw: GlyphRunRef<'_>, glyphs: &mut dyn Iterator<Item = Glyph>) {
        if self.inside > 0 {
            self.inner.glyph_run(draw, glyphs);
        }
    }

    fn blurred_rounded_rect(&mut self, draw: BlurredRoundedRect) {
        if self.inside > 0 {
            self.inner.blurred_rounded_rect(draw);
        }
    }
}

/// Convenience helper: render the root scene of a [`masonry_core::app::VisualLayerPlan`] into
/// `buffer` using `dirty_rects`.
pub fn rasterize_root_layer(
    renderer: &mut CpuLayerRenderer,
    plan: &masonry_core::app::VisualLayerPlan,
    scale_factor: f64,
    dirty_rects: &[PixelRect],
    buffer: &mut LayerBuffer,
) -> Result<RasterResult, RenderError> {
    let Some(layer) = plan.root_layer() else {
        return Ok(RasterResult {
            changed_areas: Vec::new(),
            rasterized_pixels: 0,
            full_redraw: false,
        });
    };
    let masonry_core::app::VisualLayerKind::Scene(scene) = &layer.kind else {
        return Ok(RasterResult {
            changed_areas: Vec::new(),
            rasterized_pixels: 0,
            full_redraw: false,
        });
    };
    let transform = Affine::scale(scale_factor) * layer.transform;
    renderer.render_dirty(scene, transform, dirty_rects, buffer)
}

/// Fill a solid rectangle in a scene with `color` (useful for tests and clear layers).
pub fn solid_color_scene(rect: Rect, color: Color) -> Scene {
    let mut scene = Scene::new();
    let brush = Brush::Solid(color);
    Painter::new(&mut scene).fill_rect(rect, &brush);
    scene
}
