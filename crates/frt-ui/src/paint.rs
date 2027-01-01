//! Simple pictures without a widget tree: areas, lines, and single lines of text.
//!
//! The UI service draws tabs, titles and borders with it. They are small and change rarely, so each
//! picture is always painted as a whole.

use masonry_core::core::{BrushIndex, render_text};
use masonry_core::imaging::Painter;
use masonry_core::imaging::record::Scene;
use masonry_core::kurbo::{Affine, Line, RoundedRect, Stroke};
pub use masonry_core::kurbo::{Point, Rect, Vec2};
use masonry_core::peniko::Brush;
pub use masonry_core::peniko::Color;
use parley::fontique::{Collection, CollectionOptions, FallbackKey, FamilyId, Script, SourceCache};
use parley::{FontContext, FontWeight, GenericFamily, Layout, LayoutContext, StyleProperty};

use crate::host::Font;
use crate::render::{CpuLayerRenderer, LayerBuffer, RenderError};

/// In points, from the upper left corner of the picture. Later ones cover earlier ones.
#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    Area {
        place: Rect,
        color: Color,
        /// Of its corners.
        radius: f64,
    },
    Line {
        from: Point,
        to: Point,
        color: Color,
        width: f64,
    },
    /// One line, in the middle of the height. If there is too little space, it ends with "…".
    Text {
        place: Rect,
        text: String,
        size: f32,
        bold: bool,
        color: Color,
    },
}

/// Whose letters a font may have.
const SCRIPTS: [[u8; 4]; 33] = [
    *b"Latn", *b"Grek", *b"Cyrl", *b"Arab", *b"Hebr", *b"Hani", *b"Hira", *b"Kana", *b"Hang",
    *b"Bopo", *b"Thai", *b"Laoo", *b"Khmr", *b"Mymr", *b"Tibt", *b"Mong", *b"Deva", *b"Beng",
    *b"Guru", *b"Gujr", *b"Orya", *b"Taml", *b"Telu", *b"Knda", *b"Mlym", *b"Sinh", *b"Geor",
    *b"Armn", *b"Ethi", *b"Syrc", *b"Thaa", *b"Cher", *b"Zyyy",
];
const END: &str = "…";

/// Letters that the fonts before lack come from these ones.
pub(crate) fn add_fallbacks(collection: &mut Collection, families: &[FamilyId]) {
    collection.append_generic_families(GenericFamily::Emoji, families.iter().copied());
    for script in SCRIPTS {
        let key = FallbackKey::new(Script::from_bytes(script), None);
        collection.append_fallbacks(key, families.iter().copied());
    }
}

pub struct MarkPainter {
    fonts: FontContext,
    layouts: LayoutContext<BrushIndex>,
    renderer: CpuLayerRenderer,
}

impl MarkPainter {
    /// The first font is for ordinary text.
    pub fn new(fonts: impl IntoIterator<Item = Font>) -> Self {
        let mut collection = Collection::new(CollectionOptions {
            system_fonts: false,
            ..Default::default()
        });
        for (at, font) in fonts.into_iter().enumerate() {
            let found = collection.register_fonts(font.blob(), None);
            let families: Vec<_> = found.iter().map(|(family, _)| *family).collect();
            if at == 0 {
                collection
                    .append_generic_families(GenericFamily::SystemUi, families.iter().copied());
            }
            add_fallbacks(&mut collection, &families);
        }
        Self {
            fonts: FontContext {
                collection,
                source_cache: SourceCache::default(),
            },
            layouts: LayoutContext::new(),
            renderer: CpuLayerRenderer::new(None),
        }
    }

    fn line(&mut self, text: &str, size: f32, bold: bool) -> Layout<BrushIndex> {
        let mut builder = self
            .layouts
            .ranged_builder(&mut self.fonts, text, 1.0, true);
        builder.push_default(GenericFamily::SystemUi);
        builder.push_default(StyleProperty::FontSize(size));
        if bold {
            builder.push_default(StyleProperty::FontWeight(FontWeight::BOLD));
        }
        let mut layout = builder.build(text);
        layout.break_all_lines(None);
        layout
    }

    /// How wide a text is, in points.
    pub fn width(&mut self, text: &str, size: f32, bold: bool) -> f64 {
        f64::from(self.line(text, size, bold).width())
    }

    /// As much of the text as there is space for.
    fn fitting(&mut self, text: &str, size: f32, bold: bool, width: f64) -> Layout<BrushIndex> {
        // Whatever comes from others may contain anything, but it stays on its line.
        let text: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let whole = self.line(&text, size, bold);
        if f64::from(whole.width()) <= width {
            return whole;
        }
        let ends: Vec<_> = text.char_indices().map(|(at, _)| at).collect();
        let cut = |end: usize| format!("{}{END}", text[..ends[end]].trim_end());
        let (mut fits, mut too_long) = (0, ends.len());
        while too_long - fits > 1 {
            let middle = (fits + too_long) / 2;
            if self.width(&cut(middle), size, bold) <= width {
                fits = middle;
            } else {
                too_long = middle;
            }
        }
        self.line(&cut(fits), size, bold)
    }

    /// Replace the whole picture. Wherever nothing is, it is transparent.
    pub fn paint(
        &mut self,
        marks: &[Mark],
        scale: f64,
        buffer: &mut LayerBuffer,
    ) -> Result<(), RenderError> {
        let mut scene = Scene::new();
        let mut painter = Painter::new(&mut scene);
        for mark in marks {
            match mark {
                Mark::Area {
                    place,
                    color,
                    radius,
                } => {
                    let brush = Brush::Solid(*color);
                    if *radius > 0.0 {
                        let shape = RoundedRect::from_rect(*place, *radius);
                        painter.fill(shape, &brush).draw();
                    } else {
                        painter.fill_rect(*place, &brush);
                    }
                }
                Mark::Line {
                    from,
                    to,
                    color,
                    width,
                } => {
                    let (brush, stroke) = (Brush::Solid(*color), Stroke::new(*width));
                    let line = Line::new(*from, *to);
                    painter.stroke(line, &stroke, &brush).draw();
                }
                Mark::Text {
                    place,
                    text,
                    size,
                    bold,
                    color,
                } => {
                    let line = self.fitting(text, *size, *bold, place.width());
                    if f64::from(line.width()) > place.width() {
                        // Not even "…" fits.
                        continue;
                    }
                    let y = place.y0 + (place.height() - f64::from(line.height())) / 2.0;
                    let at = Affine::translate((place.x0, y));
                    render_text(&mut painter, at, &line, &[Brush::Solid(*color)], false);
                }
            }
        }
        let scale = Affine::scale(scale);
        self.renderer.render_full(&scene, scale, buffer).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painter() -> MarkPainter {
        let font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").unwrap();
        MarkPainter::new([Font::from(font)])
    }

    fn text(place: Rect, text: &str) -> Mark {
        Mark::Text {
            place,
            text: text.into(),
            size: 13.0,
            bold: false,
            color: Color::WHITE,
        }
    }

    /// The first and the last column in which something is.
    fn columns(buffer: &LayerBuffer) -> Option<(u32, u32)> {
        let is_used = |x: &u32| (0..buffer.height()).any(|y| buffer.pixel(*x, y)[3] > 0);
        let first = (0..buffer.width()).find(is_used)?;
        Some((first, (0..buffer.width()).rfind(is_used)?))
    }

    #[test]
    fn a_long_text_ends_where_its_place_ends() {
        let mut painter = painter();
        for width in [5.0, 20.0, 60.0, 100.0] {
            let place = Rect::new(10.0, 0.0, 10.0 + width, 26.0);
            let mut buffer = LayerBuffer::new(400, 52);
            let long = text(place, "Costs of the whole\nproject in the year 2026");
            painter.paint(&[long], 2.0, &mut buffer).unwrap();
            match columns(&buffer) {
                Some((first, last)) => {
                    assert!(first >= 18, "{width}: {first}");
                    assert!(last <= 21 + 2 * width as u32, "{width}: {last}");
                }
                None => assert!(width < 20.0, "nothing is left of it at {width}"),
            }
        }
        let short = painter.width("Costs", 13.0, false);
        let place = Rect::new(0.0, 0.0, short + 1.0, 26.0);
        let (mut all, mut same) = (LayerBuffer::new(100, 26), LayerBuffer::new(100, 26));
        painter
            .paint(&[text(place, "Costs")], 1.0, &mut all)
            .unwrap();
        let wide = Rect::new(0.0, 0.0, 100.0, 26.0);
        painter
            .paint(&[text(wide, "Costs")], 1.0, &mut same)
            .unwrap();
        assert_eq!(all.pixels(), same.pixels());
    }

    #[test]
    fn a_picture_is_replaced_as_a_whole() {
        let mut painter = painter();
        let mut buffer = LayerBuffer::new(20, 20);
        let area = |color| Mark::Area {
            place: Rect::new(0.0, 0.0, 20.0, 10.0),
            color,
            radius: 0.0,
        };
        let red = Color::from_rgb8(255, 0, 0);
        painter.paint(&[area(red)], 1.0, &mut buffer).unwrap();
        assert_eq!(buffer.pixel(5, 5), [255, 0, 0, 255]);
        assert_eq!(buffer.pixel(5, 15), [0; 4]);
        painter.paint(&[], 1.0, &mut buffer).unwrap();
        assert_eq!(buffer.pixel(5, 5), [0; 4]);
    }
}
