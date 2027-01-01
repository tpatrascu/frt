//! Where the layers of a pane are visible, and which part of their pictures.
//!
//! The desktop does not cut a surface at the one that it belongs to. So everything is calculated here,
//! and an app cannot draw outside of its pane, whatever it says.

use std::collections::HashMap;

use crate::proto::{Content, Layer, PixelRect, Rect};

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

/// The desktop counts parts of pixels in these steps. A part without a size would be a mistake for
/// which it ends the whole service, and an app could cause that by stretching a pixel over kilometres.
const SMALLEST: f64 = 1.0 / 256.0;

/// Left, top, right, bottom.
type Edges = [f64; 4];

fn edges(rect: &Rect, from: (f64, f64)) -> Edges {
    let (x, y) = (from.0 + rect.x, from.1 + rect.y);
    [x, y, x + rect.width, y + rect.height]
}

fn common(a: Edges, b: Edges) -> Edges {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

/// The visible part of a picture, or nothing.
///
/// The desktop knows places only in whole points. Both edges are rounded, and the picture is cut where
/// they were before, so it is never stretched by more than half a point.
///
/// Something that moves is never stretched at all, because its text would become blurred. Whatever it
/// has of a point at its edges is missing, and the next one lies over it by at least a point.
fn cut(whole: Edges, clip: Edges, source: &PixelRect, moves: bool) -> Option<Shown> {
    let mut seen = common(whole, clip);
    if seen[2] <= seen[0] || seen[3] <= seen[1] {
        return None;
    }
    if moves {
        // A calculation with parts of a pixel is not exact.
        const NEARLY: f64 = 1e-6;
        let [x0, y0, x1, y1] = seen;
        seen = [
            (x0 - NEARLY).ceil(),
            (y0 - NEARLY).ceil(),
            (x1 + NEARLY).floor(),
            (y1 + NEARLY).floor(),
        ];
    }
    let [x0, y0, x1, y1] = seen.map(|at| at.round() as i32);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    // The part of the picture between two places, from its beginning.
    let part = |from: f64, to: f64, all: f64, pixels: u32| {
        let pixels = f64::from(pixels);
        let scale = pixels / all;
        // The desktop ends the connection if this leaves the buffer, also by a part of a pixel.
        let length = ((to - from) * scale).max(SMALLEST).min(pixels);
        ((from * scale).min(pixels - length).max(0.0), length)
    };
    let (x, width) = part(
        seen[0] - whole[0],
        seen[2] - whole[0],
        whole[2] - whole[0],
        source.width,
    );
    let (y, height) = part(
        seen[1] - whole[1],
        seen[3] - whole[1],
        whole[3] - whole[1],
        source.height,
    );
    Some(Shown {
        place: Area {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        },
        source: Area {
            x: f64::from(source.x) + x,
            y: f64::from(source.y) + y,
            width,
            height,
        },
    })
}

/// All layers of a pane from behind to the front, with what is visible of each. A layer is in front
/// of its parent, and cut by the clips of all that it belongs to.
///
/// `root` is a popup, or `None` for the pane itself, and `size` is its size.
///
/// `offsets` says how far the content of a layer has moved, if it can.
///
/// The layers have passed the checks of [`crate::pane`], so there is no circle.
pub fn arrange(
    layers: &HashMap<u32, Layer>,
    root: Option<u32>,
    offsets: impl Fn(u32) -> f64,
    size: (i32, i32),
) -> Vec<(u32, Option<Shown>)> {
    let mut children: HashMap<Option<u32>, Vec<&Layer>> = HashMap::new();
    for layer in layers.values() {
        children.entry(layer.parent).or_default().push(layer);
    }
    for list in children.values_mut() {
        // The first one is taken from the end.
        list.sort_unstable_by_key(|layer| std::cmp::Reverse((layer.order, layer.id)));
    }
    let all = [0.0, 0.0, f64::from(size.0), f64::from(size.1)];
    let mut found = Vec::with_capacity(layers.len());
    let mut next: Vec<(&Layer, (f64, f64), Edges, bool)> = Vec::new();
    let mut add = |next: &mut Vec<_>, parent, corner, clip, moves| {
        let list = children.remove(&parent).unwrap_or_default();
        next.extend(list.into_iter().map(|layer| (layer, corner, clip, moves)));
    };
    add(&mut next, root, (0.0, 0.0), all, false);
    while let Some((layer, from, clip, moves)) = next.pop() {
        const ONE: PixelRect = PixelRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        let whole = edges(&layer.position, from);
        let own = layer.clip.as_ref().map(|clip| edges(clip, from));
        let clip = own.map_or(clip, |own| common(own, clip));
        let source = match &layer.content {
            Content::Color { .. } => &ONE,
            Content::Pixels { source, .. } => source,
        };
        found.push((layer.id, cut(whole, clip, source, moves)));
        let mut corner = (whole[0], whole[1]);
        let mut inner = clip;
        if layer.scroll.is_some() {
            corner.1 -= offsets(layer.id);
            inner = common(whole, clip);
        }
        let moves = moves || layer.scroll.is_some();
        add(&mut next, Some(layer.id), corner, inner, moves);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Scroll;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Twice as many pixels as points.
    fn layer(id: u32, parent: Option<u32>, position: Rect) -> Layer {
        let source = PixelRect {
            x: 10,
            y: 20,
            width: 2 * position.width as u32,
            height: 2 * position.height as u32,
        };
        Layer {
            id,
            parent,
            order: 0,
            position,
            clip: None,
            scroll: None,
            content: Content::Pixels {
                buffer: 0,
                source,
                opaque: true,
                changed: Vec::new(),
            },
        }
    }

    /// Its number, its place, and its part of the picture.
    type Numbers = (u32, Option<([i32; 4], [f64; 4])>);

    fn arranged(layers: Vec<Layer>) -> Vec<Numbers> {
        moved(layers, 0.0)
    }

    fn moved(layers: Vec<Layer>, offset: f64) -> Vec<Numbers> {
        let layers = layers.into_iter().map(|layer| (layer.id, layer)).collect();
        let numbers = |shown: Shown| {
            let (place, source) = (shown.place, shown.source);
            (
                [place.x, place.y, place.width, place.height],
                [source.x, source.y, source.width, source.height],
            )
        };
        let all = arrange(&layers, None, |_| offset, (200, 100)).into_iter();
        all.map(|(id, shown)| (id, shown.map(numbers))).collect()
    }

    #[test]
    fn a_layer_is_cut_at_the_pane_and_at_its_clip() {
        let all = arranged(vec![layer(1, None, rect(5.0, 6.0, 100.0, 50.0))]);
        let whole = ([5, 6, 100, 50], [10.0, 20.0, 200.0, 100.0]);
        assert_eq!(all, [(1, Some(whole))]);

        let mut clipped = layer(1, None, rect(-20.0, 0.0, 100.0, 50.0));
        clipped.clip = Some(rect(-500.0, 0.0, 1000.0, 25.0));
        let seen = ([0, 0, 80, 25], [50.0, 20.0, 160.0, 50.0]);
        assert_eq!(arranged(vec![clipped]), [(1, Some(seen))]);

        for gone in [
            rect(200.0, 0.0, 10.0, 10.0),
            rect(0.0, 0.0, 0.0, 50.0),
            rect(0.1, 0.0, 0.2, 50.0),
        ] {
            assert_eq!(arranged(vec![layer(1, None, gone)]), [(1, None)]);
        }
    }

    /// The desktop cuts off whatever is smaller than 1/256.
    #[test]
    fn a_stretched_pixel_never_loses_its_size() {
        for corner in [0.0, -17.0, -333_333.0, -999_900.0] {
            let mut layer = layer(1, None, rect(corner, corner, 1_000_000.0, 1_000_000.0));
            let Content::Pixels { source, .. } = &mut layer.content else {
                unreachable!()
            };
            (source.width, source.height) = (1, 1);
            let [(_, Some((_, seen)))] = arranged(vec![layer])[..] else {
                panic!("nothing is visible")
            };
            let steps = seen.map(|at| (at * 256.0) as i64);
            let fits = |from: i64, length: i64, start: i64| {
                length > 0 && from >= start * 256 && from + length <= (start + 1) * 256
            };
            assert!(fits(steps[0], steps[2], 10), "{seen:?}");
            assert!(fits(steps[1], steps[3], 20), "{seen:?}");
        }
    }

    /// Something that moves is rounded to whole points, also if it is a little smaller than one.
    #[test]
    fn a_picture_never_leaves_its_buffer() {
        for side in [1, 2, 7, 100, 16_383, 16_384] {
            for points in [1.0, 2.0, 50.0] {
                for less in [0.0, 1e-9, 9.9e-7, 1e-6, 1.1e-6, 1e-3] {
                    for (moves, at) in [0.0, 1e-7, 9.9e-7, -9.9e-7, 0.5, -0.5]
                        .into_iter()
                        .flat_map(|at| [(true, at), (false, at)])
                    {
                        let place = rect(at, at, points - less, points - less);
                        let mut page = layer(2, moves.then_some(1), place);
                        let Content::Pixels { source, .. } = &mut page.content else {
                            unreachable!()
                        };
                        (source.width, source.height) = (side, side);
                        let all = arranged(vec![list(rect(0.0, 0.0, 100.0, 50.0)), page]);
                        let found = all.iter().find(|(id, _)| *id == 2).unwrap();
                        let Some((_, seen)) = found.1 else { continue };
                        let steps = seen.map(|at| (at * 256.0) as i64);
                        for (from, length, start) in
                            [(steps[0], steps[2], 10), (steps[1], steps[3], 20)]
                        {
                            let end = (start + i64::from(side)) * 256;
                            let is_inside = from >= start * 256 && from + length <= end;
                            assert!(
                                is_inside,
                                "{side} pixels, {points} - {less} at {at}: {seen:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_layer_is_cut_by_the_clips_of_all_above_it() {
        let mut outer = layer(1, None, rect(50.0, 0.0, 100.0, 100.0));
        outer.clip = Some(rect(60.0, 10.0, 40.0, 40.0));
        let mut middle = layer(2, Some(1), rect(-50.0, 0.0, 200.0, 100.0));
        middle.clip = Some(rect(20.0, 0.0, 100.0, 20.0));
        let inner = layer(3, Some(2), rect(0.0, 0.0, 200.0, 100.0));
        let places: Vec<_> = arranged(vec![inner, outer, middle])
            .into_iter()
            .map(|(id, seen)| (id, seen.unwrap().0))
            .collect();
        let cut = [70, 10, 30, 10];
        assert_eq!(places, [(1, [60, 10, 40, 40]), (2, cut), (3, cut)]);
    }

    fn list(position: Rect) -> Layer {
        Layer {
            scroll: Some(Scroll {
                length: 100_000.0,
                offset: 0.0,
                moved: 0.0,
                row: 20.0,
            }),
            ..layer(1, None, position)
        }
    }

    /// Two pages of a list, which lie over each other by two points.
    #[test]
    fn the_content_moves_and_its_layer_does_not() {
        let page = |id, y| layer(id, Some(1), rect(0.0, y, 100.0, 62.0));
        let layers = || {
            vec![
                list(rect(10.0, 20.0, 100.0, 50.0)),
                page(2, 5_000.0),
                page(3, 5_060.0),
            ]
        };
        let all = moved(layers(), 5_030.0);
        assert_eq!(all[0].1.unwrap().0, [10, 20, 100, 50]);
        let first = ([10, 20, 100, 32], [10.0, 80.0, 200.0, 64.0]);
        let second = ([10, 50, 100, 20], [10.0, 20.0, 200.0, 40.0]);
        assert_eq!(all[1..], [(2, Some(first)), (3, Some(second))]);
        assert_eq!(moved(layers(), 0.0)[1..], [(2, None), (3, None)]);
        // Between two points, every pixel of the picture is still exactly one of the screen, and nothing
        // is missing between the pages.
        for half in 0..=144 {
            let offset = 5_000.0 + f64::from(half) * 0.5;
            let mut end = 20;
            for (_, seen) in moved(layers(), offset).into_iter().skip(1) {
                let Some((place, source)) = seen else {
                    continue;
                };
                assert_eq!(source[3], f64::from(place[3]) * 2.0, "it is stretched");
                assert_eq!(source[1].fract(), 0.0, "it is between two pixels");
                assert!(place[1] <= end, "a gap at {end}, with {offset}");
                end = place[1] + place[3];
            }
            assert_eq!(end.min(70), 70, "the end is missing, with {offset}");
        }
    }

    #[test]
    fn children_are_right_in_front_of_their_parent() {
        let all = rect(0.0, 0.0, 10.0, 10.0);
        let mut layers = vec![
            layer(1, None, all.clone()),
            layer(2, None, all.clone()),
            layer(3, Some(1), all.clone()),
            layer(4, Some(1), all.clone()),
            layer(5, Some(4), all),
        ];
        layers[1].order = 1;
        layers[2].order = 1;
        let order: Vec<_> = arranged(layers).into_iter().map(|(id, _)| id).collect();
        assert_eq!(order, [1, 4, 5, 3, 2]);
    }
}
