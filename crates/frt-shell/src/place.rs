//! Where a layer is visible, and which part of its picture.

use crate::proto::{PixelRect, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Area<T> {
    pub x: T,
    pub y: T,
    pub width: T,
    pub height: T,
}

/// What a surface shows: a part of its picture in pixels, at a place in whole points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    pub place: Area<i32>,
    pub source: Area<f64>,
}

/// Cut a layer at its clip. Returns nothing if nothing of it is visible.
///
/// The desktop knows places only in whole points. Both edges are rounded, and the picture is cut by
/// the same amount, so it is never stretched by more than half a point.
pub fn cut(position: &Rect, clip: Option<&Rect>, source: &PixelRect) -> Option<Shown> {
    let edges = |rect: &Rect| {
        let [x, y, width, height] = [rect.x, rect.y, rect.width, rect.height].map(f64::from);
        [x, y, x + width, y + height]
    };
    let whole = edges(position);
    let mut seen = whole;
    if let Some(clip) = clip {
        let clip = edges(clip);
        seen = [
            seen[0].max(clip[0]),
            seen[1].max(clip[1]),
            seen[2].min(clip[2]),
            seen[3].min(clip[3]),
        ];
    }
    let (width, height) = (whole[2] - whole[0], whole[3] - whole[1]);
    if seen[2] <= seen[0] || seen[3] <= seen[1] {
        return None;
    }
    let [x0, y0, x1, y1] = seen.map(|at| at.round() as i32);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let across = f64::from(source.width) / width;
    let down = f64::from(source.height) / height;
    Some(Shown {
        place: Area {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        },
        source: Area {
            x: f64::from(source.x) + (seen[0] - whole[0]) * across,
            y: f64::from(source.y) + (seen[1] - whole[1]) * down,
            width: (seen[2] - seen[0]) * across,
            height: (seen[3] - seen[1]) * down,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    const SOURCE: PixelRect = PixelRect {
        x: 10,
        y: 20,
        width: 200,
        height: 100,
    };

    #[test]
    fn without_a_clip_all_of_it_is_visible() {
        let shown = cut(&rect(5.0, 6.0, 100.0, 50.0), None, &SOURCE).unwrap();
        let place = shown.place;
        assert_eq!(
            [place.x, place.y, place.width, place.height],
            [5, 6, 100, 50]
        );
        let source = shown.source;
        let source = [source.x, source.y, source.width, source.height];
        assert_eq!(source, [10.0, 20.0, 200.0, 100.0]);
    }

    #[test]
    fn a_clip_cuts_the_picture_at_the_same_place() {
        // At a scale of 2. A quarter is cut at the left, and half at the bottom.
        let clip = rect(25.0, 0.0, 500.0, 25.0);
        let shown = cut(&rect(0.0, 0.0, 100.0, 50.0), Some(&clip), &SOURCE).unwrap();
        let place = shown.place;
        assert_eq!(
            [place.x, place.y, place.width, place.height],
            [25, 0, 75, 25]
        );
        let source = shown.source;
        let source = [source.x, source.y, source.width, source.height];
        assert_eq!(source, [60.0, 20.0, 150.0, 50.0]);
    }

    #[test]
    fn whatever_is_outside_is_not_shown() {
        let position = rect(0.0, 0.0, 100.0, 50.0);
        assert_eq!(
            cut(&position, Some(&rect(100.0, 0.0, 9.0, 9.0)), &SOURCE),
            None
        );
        assert_eq!(cut(&rect(0.0, 0.0, 0.0, 50.0), None, &SOURCE), None);
        assert_eq!(cut(&rect(0.1, 0.0, 0.2, 50.0), None, &SOURCE), None);
    }
}
