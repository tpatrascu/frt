//! `LayerCommit` output structures and incremental layer compositor matching `frt_ui.md#51`.
//!
//! Emits only layers that changed on a frame:
//! - Base chrome layer (`Pixels` with exact dirty-rect `changed_areas`),
//! - For each `KeyedList` a layer that the user moves, and its rows in several pages within it, so the
//!   UI service can scroll without waking the app,
//! - `External3D` placeholder layers (`Image { external_id }` at exact `window_transform` bounds),
//! - Masonry overlay subwindows (`Pixels` in painter order),
//! - Gated AccessKit `TreeUpdate` (`Some` only when `access_tree_active == true`).

use std::collections::{HashMap, HashSet};

use masonry_core::accesskit::TreeUpdate;
use masonry_core::app::{VisualLayerKind, VisualLayerPlan};
use masonry_core::core::WidgetId;
use masonry_core::kurbo::{Affine, Point, Rect, Size};
use masonry_core::peniko::Color;

use crate::host::MasonryHost;
use crate::pages::{Around, ListRows, Pages};
use crate::render::{
    CpuLayerRenderer, DirtyRectTracker, LayerBuffer, PixelRect, RasterResult, RenderError,
};

/// Stable identifier for a composited UI layer handed to the UI service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayerId(pub u64);

impl LayerId {
    /// Base chrome layer for the pane.
    pub const CHROME: Self = Self(1);
}

/// Stable identifier for a persistent CPU RGBA8 pixel buffer owned by the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RgbaBufferId(pub u64);

/// The user moves what is in this layer, without the app. The layers in it have their places from the
/// beginning of the content. All lengths are in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scroll {
    pub length: f64,
    /// The first point that is visible. It counts only for a new layer.
    pub offset: f64,
    /// How far the app has moved the content since its last frame.
    pub moved: f64,
    /// The height of a row.
    pub row: f64,
}

/// Where the buffers of a pane come from. A size never changes, so a layer gets another buffer then.
pub trait BufferSource {
    fn add(&mut self, width: u32, height: u32) -> Result<(RgbaBufferId, LayerBuffer), RenderError>;

    /// The next commit shows it no longer.
    fn remove(&mut self, id: RgbaBufferId);
}

/// Buffers that only the app itself sees.
struct OwnBuffers {
    last: u64,
}

impl BufferSource for OwnBuffers {
    fn add(&mut self, width: u32, height: u32) -> Result<(RgbaBufferId, LayerBuffer), RenderError> {
        self.last += 1;
        Ok((RgbaBufferId(self.last), LayerBuffer::new(width, height)))
    }

    fn remove(&mut self, _: RgbaBufferId) {}
}

/// The buffer of one layer. Without a size, there is none yet.
pub(crate) struct Kept {
    pub id: RgbaBufferId,
    pub buffer: LayerBuffer,
}

impl Kept {
    pub fn none() -> Self {
        Self {
            id: RgbaBufferId(0),
            buffer: LayerBuffer::new(0, 0),
        }
    }

    /// Returns true if it is a new one, with nothing in it.
    pub fn fit(
        &mut self,
        source: &mut dyn BufferSource,
        width: u32,
        height: u32,
    ) -> Result<bool, RenderError> {
        if (self.buffer.width(), self.buffer.height()) == (width, height) {
            return Ok(false);
        }
        let (id, buffer) = source.add(width, height)?;
        let old = std::mem::replace(self, Self { id, buffer });
        old.free(source);
        Ok(true)
    }

    pub fn free(self, source: &mut dyn BufferSource) {
        if self.buffer.width() > 0 {
            source.remove(self.id);
        }
    }
}

/// Content carried by a [`Layer`] (`frt_ui.md#51`).
#[derive(Debug, Clone, PartialEq)]
pub enum LayerContent {
    /// CPU-rasterized RGBA8 pixel buffer and the sub-rectangles damaged on this frame.
    Pixels {
        size: (u32, u32),
        rgba_buffer_id: RgbaBufferId,
        /// The part of the buffer that is shown at the position of the layer.
        source: PixelRect,
        /// Nothing behind it can be seen.
        opaque: bool,
        changed_areas: Vec<Rect>,
    },
    /// Externally rendered image from the app's locked GPU process (`External3D`).
    Image { external_id: u64 },
    /// Solid-color layer drawn directly by the compositor with zero pixel buffer.
    Color { rgba: [u8; 4] },
}

/// Single layer descriptor handed to the UI service (`frt_ui.md#51`).
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub id: LayerId,
    pub parent: Option<LayerId>,
    pub order: i32,
    pub position: Rect,
    pub clip: Option<Rect>,
    pub scroll: Option<Scroll>,
    pub content: LayerContent,
}

/// Incremental frame commit handed from the app to the UI service (`frt_ui.md#51`).
///
/// Unchanged frames emit no `LayerCommit` at all; changed frames include only changed layers.
#[derive(Debug)]
pub struct LayerCommit {
    pub frame: u64,
    pub changed: Vec<Layer>,
    pub removed: Vec<LayerId>,
    pub a11y: Option<TreeUpdate>,
}

#[derive(Debug, Clone, PartialEq)]
struct LastLayerMeta {
    position: Rect,
    clip: Option<Rect>,
    external_id: Option<u64>,
}

struct OverlayBuffer {
    layer_id: LayerId,
    /// Moves the layer above in a popup that is too low for it.
    scroll_id: Option<LayerId>,
    kept: Kept,
}

/// An overlay that the UI service shows outside of the pane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InPopup {
    /// The number of the popup.
    pub popup: LayerId,
    /// In points. The overlay may be larger.
    pub size: Size,
}

/// Manages persistent RGBA8 buffers for the base chrome layer, scrollable `KeyedList` layers,
/// and overlay subwindows, diffing layer metadata and emitting minimal [`LayerCommit`]s.
///
/// Shares a single [`CpuLayerRenderer`] (and its persistent `vello_cpu` glyph atlas cache) across
/// all layers so glyph memory is never duplicated per layer.
pub struct LayerCompositor {
    source: Box<dyn BufferSource>,
    chrome: Kept,
    renderer: CpuLayerRenderer,
    chrome_position: Rect,
    chrome_last_position: Option<Rect>,
    clear_color: Option<Color>,
    next_layer_id: u64,
    lists: HashMap<WidgetId, Pages>,
    has_more: bool,
    external_layer_ids: HashMap<WidgetId, LayerId>,
    external_last_meta: HashMap<WidgetId, LastLayerMeta>,
    overlay_buffers: HashMap<WidgetId, OverlayBuffer>,
    popups: HashMap<WidgetId, InPopup>,
    active_layers: HashSet<LayerId>,
}

impl LayerCompositor {
    /// Create a compositor for a pane of physical size `(width, height)`.
    pub fn new(width: u32, height: u32, clear_color: Option<Color>) -> Self {
        Self {
            source: Box::new(OwnBuffers { last: 1 }),
            chrome: Kept {
                id: RgbaBufferId(1),
                buffer: LayerBuffer::new(width, height),
            },
            renderer: CpuLayerRenderer::new(clear_color),
            chrome_position: Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
            chrome_last_position: None,
            clear_color,
            next_layer_id: 2,
            lists: HashMap::new(),
            has_more: false,
            external_layer_ids: HashMap::new(),
            external_last_meta: HashMap::new(),
            overlay_buffers: HashMap::new(),
            popups: HashMap::new(),
            active_layers: HashSet::new(),
        }
    }

    /// Draw into other buffers from now on. The next frame has all layers in it, as the first one.
    pub fn use_buffers(&mut self, source: Box<dyn BufferSource>) {
        self.source = source;
        self.chrome = Kept::none();
        self.chrome_last_position = None;
        self.lists.clear();
        self.external_last_meta.clear();
        self.overlay_buffers.clear();
        self.popups.clear();
        self.active_layers.clear();
    }

    /// Show this overlay in a popup. Before it is drawn for the first time.
    pub(crate) fn use_popup(&mut self, overlay: WidgetId, popup: InPopup) {
        self.popups.insert(overlay, popup);
    }

    /// Whether the UI service still shows layers of this overlay.
    pub(crate) fn has_overlay(&self, overlay: WidgetId) -> bool {
        self.overlay_buffers.contains_key(&overlay)
    }

    /// Borrow the base chrome pixel buffer.
    pub fn chrome_buffer(&self) -> &LayerBuffer {
        &self.chrome.buffer
    }

    /// Borrow a pixel buffer by its [`RgbaBufferId`].
    pub fn buffer_by_id(&self, id: RgbaBufferId) -> Option<&LayerBuffer> {
        if id == self.chrome.id {
            return Some(&self.chrome.buffer);
        }
        let mut pages = self.lists.values().flat_map(Pages::buffers);
        if let Some(page) = pages.find(|page| page.id == id) {
            return Some(&page.buffer);
        }
        for ob in self.overlay_buffers.values() {
            if ob.kept.id == id {
                return Some(&ob.kept.buffer);
            }
        }
        None
    }

    /// Total bytes allocated across all persistent CPU RGBA8 layer buffers (chrome + scrollable
    /// 3-screen list buffers + overlays).
    pub fn total_pixel_buffer_bytes(&self) -> usize {
        let mut total = self.chrome.buffer.pixels().len();
        for page in self.lists.values().flat_map(Pages::buffers) {
            total += page.buffer.pixels().len();
        }
        for ob in self.overlay_buffers.values() {
            total += ob.kept.buffer.pixels().len();
        }
        total
    }

    /// Rows of the reserve that come with the next frame.
    pub fn has_more(&self) -> bool {
        self.has_more
    }

    /// The list that this layer belongs to.
    pub fn list_of(&self, layer: LayerId) -> Option<WidgetId> {
        let mut lists = self.lists.iter();
        lists.find(|(_, it)| it.layer == layer).map(|(id, _)| *id)
    }

    /// True if all persistent buffers have completed their initial draw.
    pub fn is_initialized(&self) -> bool {
        self.chrome.buffer.is_initialized()
    }

    /// Invalidate buffers after a pane resize or rescale.
    pub fn on_resize(&mut self) {
        self.chrome_last_position = None;
        self.external_last_meta.clear();
        self.lists.values_mut().for_each(Pages::forget);
    }

    /// Rasterize dirty rectangles into the affected layer buffers and build a minimal
    /// [`LayerCommit`] containing only layers that changed on `frame_no`.
    #[allow(clippy::too_many_arguments)]
    pub fn compose_frame(
        &mut self,
        frame_no: u64,
        host: &MasonryHost,
        plan: &VisualLayerPlan,
        a11y: Option<TreeUpdate>,
        chrome_dirty: &mut DirtyRectTracker,
        lists: &[ListRows],
        external_3d: &[(u64, WidgetId)],
    ) -> Result<(LayerCommit, RasterResult), RenderError> {
        let is_opaque = self
            .clear_color
            .is_some_and(|color| color.components[3] >= 1.0);
        let pane_phys = host.size();
        let scale = host.scale_factor();
        let pane_logical = Rect::new(
            0.0,
            0.0,
            f64::from(pane_phys.width) / scale,
            f64::from(pane_phys.height) / scale,
        );

        let root_scene = plan.root_layer().and_then(|l| match &l.kind {
            VisualLayerKind::Scene(scene) => Some((scene, l.transform)),
            VisualLayerKind::External { .. } => None,
        });

        // Resolve window-space rects for all list layers and External3D layers.
        let mut child_rects: Vec<Rect> = Vec::new();
        let mut resolved_lists: Vec<(&ListRows, Rect)> = Vec::new();
        for rows in lists {
            if let Some(rect) = place_of(host, rows.widget_id)
                && rect.width() > 0.0
                && rect.height() > 0.0
            {
                child_rects.push(rect);
                resolved_lists.push((rows, rect));
            }
        }
        let mut resolved_externals: Vec<(u64, WidgetId, Rect)> = Vec::new();
        for &(ext_id, wid) in external_3d {
            if let Some(rect) = place_of(host, wid)
                && rect.width() > 0.0
                && rect.height() > 0.0
            {
                child_rects.push(rect);
                resolved_externals.push((ext_id, wid, rect));
            }
        }

        // Derive the non-overlapping chrome layer rect when child layers cleanly tile a side
        // (e.g. top header above list + External3D), otherwise use the full pane rect.
        let chrome_rect = compute_chrome_rect(pane_logical, &child_rects);
        self.chrome_position = chrome_rect;

        let mut changed_layers = Vec::new();
        let mut next_active = HashSet::new();
        let mut total_raster_pixels = 0u64;
        let mut all_changed_areas = Vec::new();
        let mut any_full = false;

        // 1. Base chrome layer (`LayerId::CHROME`).
        if chrome_rect.width() > 0.0 && chrome_rect.height() > 0.0 {
            next_active.insert(LayerId::CHROME);
            let cw = (chrome_rect.width() * scale).round().max(1.0) as u32;
            let ch = (chrome_rect.height() * scale).round().max(1.0) as u32;
            let resized = self.chrome.fit(&mut *self.source, cw, ch)?;
            let pos_changed = self.chrome_last_position != Some(chrome_rect);

            // Convert pane-space chrome dirty rects into chrome-local coordinates, excluding
            // areas that belong exclusively to child list / External3D layers.
            let raw_chrome_rects = if resized || !self.chrome.buffer.is_initialized() || pos_changed
            {
                chrome_dirty.clear();
                vec![PixelRect {
                    x0: 0,
                    y0: 0,
                    x1: cw,
                    y1: ch,
                }]
            } else {
                let pane_rects = chrome_dirty.take(pane_phys.width, pane_phys.height);
                let cx0 = (chrome_rect.x0 * scale).floor() as u32;
                let cy0 = (chrome_rect.y0 * scale).floor() as u32;
                let cx1 = cx0 + cw;
                let cy1 = cy0 + ch;
                pane_rects
                    .into_iter()
                    .filter_map(|r| {
                        let ix0 = r.x0.max(cx0);
                        let iy0 = r.y0.max(cy0);
                        let ix1 = r.x1.min(cx1);
                        let iy1 = r.y1.min(cy1);
                        if ix1 > ix0 && iy1 > iy0 {
                            Some(PixelRect {
                                x0: ix0 - cx0,
                                y0: iy0 - cy0,
                                x1: ix1 - cx0,
                                y1: iy1 - cy0,
                            })
                        } else {
                            None
                        }
                    })
                    .collect()
            };

            if !raw_chrome_rects.is_empty() || pos_changed {
                let mut layer_changed_areas = Vec::new();
                if let Some((scene, layer_tf)) = root_scene
                    && !raw_chrome_rects.is_empty()
                {
                    let scene_tf = Affine::translate((
                        -(chrome_rect.x0 * scale).round(),
                        -(chrome_rect.y0 * scale).round(),
                    )) * Affine::scale(scale)
                        * layer_tf;
                    self.renderer.set_clear_color(self.clear_color);
                    let res = self.renderer.render_dirty(
                        scene,
                        scene_tf,
                        &raw_chrome_rects,
                        &mut self.chrome.buffer,
                    )?;
                    total_raster_pixels += res.rasterized_pixels;
                    any_full |= res.full_redraw;
                    layer_changed_areas = res.changed_areas;
                    all_changed_areas.extend(layer_changed_areas.iter().copied());
                }
                self.chrome_last_position = Some(chrome_rect);
                changed_layers.push(Layer {
                    id: LayerId::CHROME,
                    parent: None,
                    order: 0,
                    position: chrome_rect,
                    clip: Some(chrome_rect),
                    scroll: None,
                    content: LayerContent::Pixels {
                        size: (cw, ch),
                        rgba_buffer_id: self.chrome.id,
                        source: top_of_buffer(cw, ch),
                        opaque: is_opaque,
                        changed_areas: layer_changed_areas,
                    },
                });
            }
        } else {
            chrome_dirty.clear();
        }

        // 2. Lists. The user moves their pages without the app.
        self.has_more = false;
        let background = self.clear_color.map_or([0; 4], |color| {
            let alpha = color.components[3];
            let [red, green, blue, _] = color.components;
            [red * alpha, green * alpha, blue * alpha, alpha].map(|at| (at * 255.0).round() as u8)
        });
        for (idx, (rows, place)) in resolved_lists.iter().enumerate() {
            let next = &mut self.next_layer_id;
            let mut new_layer = || {
                *next += 1;
                LayerId(*next - 1)
            };
            let pages = self
                .lists
                .entry(rows.widget_id)
                .or_insert_with(|| Pages::new(new_layer()));
            self.renderer.set_clear_color(self.clear_color);
            let around = Around {
                scene: root_scene,
                place: *place,
                scale,
                order: 10 + idx as i32,
                background,
                is_opaque,
            };
            let drawn = pages.draw(
                rows,
                &around,
                &mut *self.source,
                &mut self.renderer,
                &mut new_layer,
            )?;
            total_raster_pixels += drawn.pixels;
            all_changed_areas.extend(drawn.areas);
            changed_layers.extend(drawn.layers);
            next_active.extend(drawn.active);
            self.has_more |= drawn.has_more;
        }
        let is_there = |id: &WidgetId| resolved_lists.iter().any(|(rows, _)| rows.widget_id == *id);
        for (_, gone) in self.lists.extract_if(|id, _| !is_there(id)) {
            gone.free(&mut *self.source);
        }

        // 3. `External3D` placeholder layers (`LayerContent::Image { external_id }`).
        for (idx, (ext_id, wid, rect)) in resolved_externals.into_iter().enumerate() {
            let layer_id = *self.external_layer_ids.entry(wid).or_insert_with(|| {
                let id = LayerId(self.next_layer_id);
                self.next_layer_id += 1;
                id
            });
            next_active.insert(layer_id);

            let meta = LastLayerMeta {
                position: rect,
                clip: Some(rect),
                external_id: Some(ext_id),
            };
            if self.external_last_meta.get(&wid) != Some(&meta) {
                self.external_last_meta.insert(wid, meta);
                changed_layers.push(Layer {
                    id: layer_id,
                    parent: None,
                    order: 20 + idx as i32,
                    position: rect,
                    clip: Some(rect),
                    scroll: None,
                    content: LayerContent::Image {
                        external_id: ext_id,
                    },
                });
            }
        }

        // When such a layer comes back, it is new.
        let layers = &self.external_layer_ids;
        self.external_last_meta.retain(|widget, _| {
            let layer = layers.get(widget);
            layer.is_some_and(|layer| next_active.contains(layer))
        });

        // 4. Masonry overlay subwindows (popups, tooltips, menus) in painter order.
        let mut live_overlay_widgets = HashSet::new();
        for (idx, overlay) in plan.overlay_layers().enumerate() {
            let VisualLayerKind::Scene(scene) = &overlay.kind else {
                continue;
            };
            live_overlay_widgets.insert(overlay.widget_id);
            let rect = host
                .widget_window_rect(overlay.widget_id)
                .unwrap_or(pane_logical);
            let ow = (rect.width() * scale).round().max(1.0) as u32;
            let oh = (rect.height() * scale).round().max(1.0) as u32;

            let next = &mut self.next_layer_id;
            let mut new_layer = || {
                *next += 1;
                LayerId(*next - 1)
            };
            let entry = self
                .overlay_buffers
                .entry(overlay.widget_id)
                .or_insert_with(|| OverlayBuffer {
                    layer_id: new_layer(),
                    scroll_id: None,
                    kept: Kept::none(),
                });
            next_active.insert(entry.layer_id);
            // From its own corner in a popup, and from that of the pane otherwise.
            let popup = self.popups.get(&overlay.widget_id);
            let (mut parent, position) = match popup {
                Some(popup) => (Some(popup.popup), rect.with_origin((0.0, 0.0))),
                None => (None, rect),
            };
            if let Some(popup) = popup
                && (rect.height() > popup.size.height || entry.scroll_id.is_some())
            {
                let id = *entry.scroll_id.get_or_insert_with(&mut new_layer);
                next_active.insert(id);
                changed_layers.push(Layer {
                    id,
                    parent,
                    order: 0,
                    position: popup.size.to_rect(),
                    clip: None,
                    scroll: Some(Scroll {
                        length: rect.height(),
                        offset: 0.0,
                        moved: 0.0,
                        row: 32.0,
                    }),
                    content: LayerContent::Color { rgba: [0; 4] },
                });
                parent = Some(id);
            }
            entry.kept.fit(&mut *self.source, ow, oh)?;

            self.renderer.set_clear_color(None);
            let res =
                self.renderer
                    .render_full(scene, Affine::scale(scale), &mut entry.kept.buffer)?;
            total_raster_pixels += res.rasterized_pixels;
            changed_layers.push(Layer {
                id: entry.layer_id,
                parent,
                order: 100 + idx as i32,
                position,
                clip: Some(position),
                scroll: None,
                content: LayerContent::Pixels {
                    size: (ow, oh),
                    rgba_buffer_id: entry.kept.id,
                    source: top_of_buffer(ow, oh),
                    opaque: false,
                    changed_areas: res.changed_areas,
                },
            });
        }
        let closed = self
            .overlay_buffers
            .extract_if(|wid, _| !live_overlay_widgets.contains(wid));
        for (widget, overlay) in closed {
            overlay.kept.free(&mut *self.source);
            self.popups.remove(&widget);
        }

        // 5. Compute removed layer IDs and enforce strict AccessKit gating.
        let mut removed: Vec<LayerId> = self
            .active_layers
            .difference(&next_active)
            .copied()
            .collect();
        removed.sort();
        self.active_layers = next_active;

        let gated_a11y = if host.access_tree_active() {
            a11y
        } else {
            None
        };

        let commit = LayerCommit {
            frame: frame_no,
            changed: changed_layers,
            removed,
            a11y: gated_a11y,
        };
        let raster = RasterResult {
            changed_areas: all_changed_areas,
            rasterized_pixels: total_raster_pixels,
            full_redraw: any_full,
        };
        Ok((commit, raster))
    }
}

fn top_of_buffer(width: u32, height: u32) -> PixelRect {
    PixelRect {
        x0: 0,
        y0: 0,
        x1: width,
        y1: height,
    }
}

/// Where an element is, unless it is hidden. A hidden one still knows its last place.
pub(crate) fn place_of(host: &MasonryHost, widget: WidgetId) -> Option<Rect> {
    let is_hidden = host.get_widget(widget)?.ctx().is_stashed();
    host.widget_window_rect(widget).filter(|_| !is_hidden)
}

/// Whether these cover the whole area, up to small gaps because of rounding.
fn fill(area: Rect, rects: &[Rect]) -> bool {
    const GAP: f64 = 1.5;
    // All edges cut the area into cells, and each cell has to be in one of them.
    let edges = |from: fn(&Rect) -> [f64; 2], first: f64, last: f64| {
        let inner = rects.iter().flat_map(from);
        let mut all: Vec<f64> = inner.filter(|at| (first..last).contains(at)).collect();
        all.extend([first, last]);
        all.sort_by(f64::total_cmp);
        let pairs = all.windows(2).filter(|it| it[1] - it[0] > GAP);
        pairs.map(|it| (it[0] + it[1]) / 2.0).collect::<Vec<_>>()
    };
    let down = edges(|it| [it.y0, it.y1], area.y0, area.y1);
    let mut cells = edges(|it| [it.x0, it.x1], area.x0, area.x1)
        .into_iter()
        .flat_map(|x| down.iter().map(move |y| Point::new(x, *y)));
    cells.all(|cell| rects.iter().any(|rect| rect.contains(cell)))
}

/// Compute a tight non-overlapping rectangle for the chrome layer when child layers (lists and
/// `External3D` viewports) cleanly partition one side of `pane`.
fn compute_chrome_rect(pane: Rect, child_rects: &[Rect]) -> Rect {
    if child_rects.is_empty() {
        return pane;
    }
    let mut union = child_rects[0];
    for &r in &child_rects[1..] {
        union = union.union(r);
    }
    // Whatever is between them is in no other layer.
    if !fill(union, child_rects) {
        return pane;
    }
    let eps = 1.5;
    let covers_x = (union.x0 - pane.x0).abs() <= eps && (pane.x1 - union.x1).abs() <= eps;
    let covers_y = (union.y0 - pane.y0).abs() <= eps && (pane.y1 - union.y1).abs() <= eps;

    if covers_x && covers_y {
        return Rect::ZERO;
    }
    if covers_x && (pane.y1 - union.y1).abs() <= eps && union.y0 > pane.y0 + eps {
        // Header band above full-width list / 3D row.
        return Rect::new(pane.x0, pane.y0, pane.x1, union.y0);
    }
    if covers_x && (union.y0 - pane.y0).abs() <= eps && union.y1 < pane.y1 - eps {
        // Footer band below full-width list / 3D row.
        return Rect::new(pane.x0, union.y1, pane.x1, pane.y1);
    }
    if covers_y && (pane.x1 - union.x1).abs() <= eps && union.x0 > pane.x0 + eps {
        // Left sidebar next to full-height list / 3D column.
        return Rect::new(pane.x0, pane.y0, union.x0, pane.y1);
    }
    if covers_y && (union.x0 - pane.x0).abs() <= eps && union.x1 < pane.x1 - eps {
        // Right sidebar next to full-height list / 3D column.
        return Rect::new(union.x1, pane.y0, pane.x1, pane.y1);
    }
    pane
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists and 3D views at all places of a small grid: whatever is in none of them is in the base layer.
    #[test]
    fn everything_is_in_a_layer() {
        let pane = Rect::new(0.0, 0.0, 300.0, 300.0);
        // Each child covers some cells of 3 x 3 from one corner to another.
        let all = (0..3).flat_map(|x0| (x0 + 1..4).map(move |x1| (x0, x1)));
        let all: Vec<_> = all.collect();
        let part = |x: (i32, i32), y: (i32, i32)| {
            let [x0, x1, y0, y1] = [x.0, x.1, y.0, y.1].map(|at| f64::from(at) * 100.0);
            Rect::new(x0, y0, x1, y1)
        };
        let rects = all
            .iter()
            .flat_map(|x| all.iter().map(move |y| part(*x, *y)));
        let rects: Vec<_> = rects.collect();
        let mut smaller = 0;
        for a in &rects {
            for b in &rects {
                for c in &rects {
                    let children = [*a, *b, *c];
                    let base = compute_chrome_rect(pane, &children);
                    smaller += i32::from(base != pane);
                    for (x, y) in (0..3).flat_map(|x| (0..3).map(move |y| (x, y))) {
                        let at = part((x, x + 1), (y, y + 1)).center();
                        let is_seen = children.iter().chain([&base]).any(|it| it.contains(at));
                        assert!(is_seen, "{at:?} is in no layer of {children:?}");
                    }
                }
            }
        }
        assert!(smaller > 1000, "{smaller}");
    }
}
