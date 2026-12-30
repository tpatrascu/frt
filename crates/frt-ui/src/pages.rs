//! The rows of a list, drawn into several buffers that lie one below the other.
//!
//! Whoever shows them can move them without the app. Each page remembers how its rows looked when it
//! drew them, so only those that look different are drawn again. Rows that are added above move the pages
//! and draw nothing.

use std::collections::HashMap;
use std::ops::Range;

use masonry_core::core::WidgetId;
use masonry_core::imaging::record::Scene;
use masonry_core::kurbo::{Affine, Rect, Vec2};

use crate::layer::{BufferSource, Kept, Layer, LayerContent, LayerId, Scroll};
use crate::render::{CpuLayerRenderer, PixelRect, RenderError};

/// Two pages lie over each other by so many points. Where a page ends between two pixels of the screen,
/// the next one is there already.
const OVERLAP: f64 = 2.0;
/// Nothing is there, before the first row or after the last one.
const EMPTY: u64 = 0;

/// What a list says about its rows.
#[derive(Debug, Clone)]
pub struct ListRows {
    pub widget_id: WidgetId,
    /// The first point that is visible, from the beginning of the first row.
    pub offset: f64,
    /// The offset for which the rows have their places in the window, a whole number.
    pub placed_at: f64,
    /// How far the app has moved the list since its last frame.
    pub moved: f64,
    /// By how many rows the visible ones are further down since then.
    pub shifted: i64,
    pub row_height: f64,
    pub total: usize,
    /// The rows that can be drawn now, and a number for how each of them looks.
    pub looks: HashMap<i64, u64>,
}

struct Page {
    layer: LayerId,
    kept: Kept,
    first: i64,
    /// How each row looked when it was drawn, and a last one of which there is only the beginning.
    looks: Vec<Option<u64>>,
    /// What was drawn for this frame, in pixels of the buffer.
    areas: Vec<Rect>,
    /// The first pixel from the beginning of the list, and which part was shown.
    shown: Option<(i64, PixelRect)>,
}

/// How a row looks, or `None` if it cannot be drawn now.
fn look_of(rows: &ListRows, row: i64) -> Option<u64> {
    if (0..rows.total as i64).contains(&row) {
        rows.looks.get(&row).copied()
    } else {
        Some(EMPTY)
    }
}

/// All pages of a list.
pub(crate) struct Pages {
    pub layer: LayerId,
    pages: Vec<Page>,
    /// Scale, width in pixels, rows for each page, and the height of these.
    shape: (f64, u32, i64, f64),
    /// The place of the list, and its length.
    shown: Option<(Rect, f64)>,
}

/// What a frame has done with a list.
#[derive(Default)]
pub(crate) struct Drawn {
    pub layers: Vec<Layer>,
    pub active: Vec<LayerId>,
    /// In pixels of the pane, as far as it was visible.
    pub areas: Vec<Rect>,
    pub pixels: u64,
    /// Some rows of the reserve come with the next frame.
    pub has_more: bool,
}

/// What does not belong to the list itself.
pub(crate) struct Around<'a> {
    pub scene: Option<(&'a Scene, Affine)>,
    /// Of the list in the pane, in points.
    pub place: Rect,
    pub scale: f64,
    pub order: i32,
    pub background: [u8; 4],
    pub is_opaque: bool,
}

impl Pages {
    pub fn new(layer: LayerId) -> Self {
        Self {
            layer,
            pages: Vec::new(),
            shape: (0.0, 0, 0, 0.0),
            shown: None,
        }
    }

    pub fn buffers(&self) -> impl Iterator<Item = &Kept> {
        self.pages.iter().map(|page| &page.kept)
    }

    /// Everything has to be drawn again.
    pub fn forget(&mut self) {
        self.shown = None;
        for page in &mut self.pages {
            page.looks.fill(None);
            page.shown = None;
        }
    }

    pub fn free(self, source: &mut dyn BufferSource) {
        for page in self.pages {
            page.kept.free(source);
        }
    }

    pub fn draw(
        &mut self,
        rows: &ListRows,
        around: &Around<'_>,
        source: &mut dyn BufferSource,
        renderer: &mut CpuLayerRenderer,
        new_layer: &mut dyn FnMut() -> LayerId,
    ) -> Result<Drawn, RenderError> {
        let (scale, height) = (around.scale, rows.row_height);
        let view = around.place.height();
        let width = (around.place.width() * scale).round().max(1.0) as u32;
        // About half a screen, so that a page is never far larger than what is needed of it.
        let count = (view / 2.0 / height).ceil().max(1.0) as i64;
        let shape = (scale, width, count, height);
        if self.shape != shape {
            self.shape = shape;
            self.forget();
        }
        let pixel_of = |row: i64| row as f64 * height * scale;
        let lines = pixel_of(count).ceil() as u32 + (OVERLAP * scale).ceil() as u32 + 1;

        if rows.shifted != 0 {
            if pixel_of(rows.shifted).fract() == 0.0 {
                for page in &mut self.pages {
                    page.first += rows.shifted;
                }
            } else {
                // The rows would be at other parts of a pixel.
                self.forget();
            }
        }

        let mut drawn = Drawn::default();
        let visible =
            (rows.offset / height).floor() as i64..((rows.offset + view) / height).ceil() as i64;
        self.choose(rows, count, source, new_layer);

        let ty = (rows.placed_at - around.place.y0) * scale;
        let tx = -(around.place.x0 * scale).round();
        // Whatever is visible, and then the reserve, of which each frame draws half a screen.
        let mut reserve = count;
        for wants_visible in [true, false] {
            for page in &mut self.pages {
                if page.kept.fit(source, width, lines)? {
                    page.looks.fill(None);
                    page.shown = None;
                }
                page.kept.buffer.mark_initialized();
                let start = pixel_of(page.first).floor() as i64;
                let mut rects: Vec<PixelRect> = Vec::new();
                for (at, look) in page.looks.iter_mut().enumerate() {
                    let row = page.first + at as i64;
                    let now = look_of(rows, row);
                    if *look == now || (visible.contains(&row) && !wants_visible) {
                        continue;
                    }
                    if now.is_none() {
                        *look = None;
                        continue;
                    }
                    if !visible.contains(&row) {
                        if wants_visible || reserve == 0 {
                            *look = None;
                            drawn.has_more |= !wants_visible;
                            continue;
                        }
                        reserve -= 1;
                    }
                    *look = now;
                    let from = (pixel_of(row).floor() as i64 - start) as u32;
                    let to = (pixel_of(row + 1).ceil() as i64 - start).min(lines.into()) as u32;
                    match rects.last_mut() {
                        Some(last) if from <= last.y1 => last.y1 = to,
                        _ => rects.push(PixelRect {
                            x0: 0,
                            y0: from,
                            x1: width,
                            y1: to,
                        }),
                    }
                }
                if rects.is_empty() {
                    continue;
                }
                page.areas.extend(rects.iter().map(|rect| rect.to_rect()));
                if let Some((scene, transform)) = around.scene {
                    let place = Affine::translate((tx, ty - start as f64)) * Affine::scale(scale);
                    let list = place.transform_rect_bbox(around.place);
                    let buffer = &mut page.kept.buffer;
                    let done =
                        renderer.render_list(scene, place * transform, list, &rects, buffer)?;
                    drawn.pixels += done.rasterized_pixels;
                }
                if wants_visible {
                    let up = start as f64 - rows.offset * scale + around.place.y0 * scale;
                    let seen = around.place.scale_from_origin(scale);
                    let areas = rects.iter().map(|rect| rect.to_rect() + Vec2::new(-tx, up));
                    drawn.areas.extend(
                        areas
                            .map(|area| area.intersect(seen))
                            .filter(|area| area.width() > 0.0 && area.height() > 0.0),
                    );
                }
            }
        }

        self.say(rows, around, lines, &visible, &mut drawn);
        Ok(drawn)
    }

    /// Give each part of the list that can be drawn a page. Those that are there already stay.
    fn choose(
        &mut self,
        rows: &ListRows,
        count: i64,
        source: &mut dyn BufferSource,
        new_layer: &mut dyn FnMut() -> LayerId,
    ) {
        let first = rows.looks.keys().min().copied();
        let last = rows.looks.keys().max().copied();
        let mut wanted = Vec::new();
        if let (Some(first), Some(last)) = (first, last) {
            let old = self.pages.first().map_or(0, |page| page.first);
            let mut next = first - (first - old).rem_euclid(count);
            while next <= last {
                wanted.push(next);
                next += count;
            }
        }
        let (mut stay, mut free): (Vec<_>, Vec<_>) = self
            .pages
            .drain(..)
            .partition(|page| wanted.contains(&page.first));
        for first in wanted {
            if stay.iter().any(|page| page.first == first) {
                continue;
            }
            let mut page = free.pop().unwrap_or_else(|| Page {
                layer: new_layer(),
                kept: Kept::none(),
                first,
                looks: Vec::new(),
                areas: Vec::new(),
                shown: None,
            });
            page.first = first;
            page.looks.clear();
            stay.push(page);
        }
        for page in &mut stay {
            page.looks.resize(count as usize + 1, None);
        }
        stay.sort_unstable_by_key(|page| page.first);
        self.pages = stay;
        for page in free {
            page.kept.free(source);
        }
    }

    /// Describe whatever is different from the last frame.
    fn say(
        &mut self,
        rows: &ListRows,
        around: &Around<'_>,
        lines: u32,
        visible: &Range<i64>,
        drawn: &mut Drawn,
    ) {
        let (scale, width, _, height) = self.shape;
        let length = rows.total as f64 * height;
        drawn.active.push(self.layer);
        if self.shown != Some((around.place, length)) || rows.moved != 0.0 {
            self.shown = Some((around.place, length));
            drawn.layers.push(Layer {
                id: self.layer,
                parent: None,
                order: around.order,
                position: around.place,
                clip: None,
                scroll: Some(Scroll {
                    length,
                    offset: rows.offset,
                    moved: rows.moved,
                    row: height,
                }),
                content: LayerContent::Color {
                    rgba: around.background,
                },
            });
        }
        for page in &mut self.pages {
            let areas = std::mem::take(&mut page.areas);
            let Some(part) = page.part(visible) else {
                page.shown = None;
                continue;
            };
            let pixel_of = |at: usize| (page.first + at as i64) as f64 * height * scale;
            let start = pixel_of(0).floor() as i64;
            let is_whole = part.end == page.looks.len();
            let source = PixelRect {
                x0: 0,
                y0: (pixel_of(part.start).ceil() as i64 - start) as u32,
                x1: width,
                y1: if is_whole {
                    lines
                } else {
                    (pixel_of(part.end).floor() as i64 - start) as u32
                },
            };
            drawn.active.push(page.layer);
            if page.shown == Some((start, source)) && areas.is_empty() {
                continue;
            }
            page.shown = Some((start, source));
            let top = (start + i64::from(source.y0)) as f64 / scale;
            drawn.layers.push(Layer {
                id: page.layer,
                parent: Some(self.layer),
                order: 0,
                position: Rect::new(
                    0.0,
                    top,
                    f64::from(width) / scale,
                    top + f64::from(source.height()) / scale,
                ),
                clip: None,
                scroll: None,
                content: LayerContent::Pixels {
                    size: (width, lines),
                    rgba_buffer_id: page.kept.id,
                    source,
                    opaque: around.is_opaque,
                    changed_areas: areas,
                },
            });
        }
    }
}

impl Page {
    /// Rows without a gap that are drawn: those that are visible, or else as many as possible.
    fn part(&self, visible: &Range<i64>) -> Option<Range<usize>> {
        let mut parts: Vec<Range<usize>> = Vec::new();
        for (at, look) in self.looks.iter().enumerate() {
            if look.is_none() {
                continue;
            }
            match parts.last_mut() {
                Some(last) if last.end == at => last.end = at + 1,
                _ => parts.push(at..at + 1),
            }
        }
        let has_rows = |part: &Range<usize>| {
            let mut looks = self.looks[part.clone()].iter();
            looks.any(|look| *look != Some(EMPTY))
        };
        let worth = |part: &Range<usize>| {
            let row = |at: usize| self.first + at as i64;
            let is_seen = row(part.start) < visible.end && row(part.end) > visible.start;
            (is_seen, part.len())
        };
        parts.into_iter().filter(has_rows).max_by_key(worth)
    }
}
