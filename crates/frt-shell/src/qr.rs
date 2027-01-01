//! A text as a picture that another device can read.

use frt_ui::paint::{Color, Mark, Rect as Exact};
use qrcodegen::{QrCode, QrCodeEcc};

/// Empty space that readers need around it, in squares.
const AROUND: i32 = 4;

/// The picture goes over several lines of a page. Each of them draws its own part, so that a page can
/// scroll by lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qr {
    size: i32,
    dark: Vec<bool>,
}

impl Qr {
    /// `None` if the text is too long. Capital letters need less space, and mean the same in all of our
    /// codes.
    pub fn new(text: &str) -> Option<Self> {
        let code = QrCode::encode_text(&text.to_uppercase(), QrCodeEcc::Low).ok()?;
        let size = code.size();
        let places = (0..size).flat_map(|y| (0..size).map(move |x| (x, y)));
        Some(Self {
            size,
            dark: places.map(|(x, y)| code.get_module(x, y)).collect(),
        })
    }

    /// The side of a square in points, and the side of the whole picture, for this space.
    fn sides(&self, width: i32) -> (i32, i32) {
        let count = self.size + 2 * AROUND;
        let square = (width / count).clamp(1, 6);
        (square, square * count)
    }

    /// How many lines it needs.
    pub fn lines(&self, width: i32, height: i32) -> u32 {
        (self.sides(width).1 as u32).div_ceil(height as u32)
    }

    /// The light ground below all lines must be drawn before anything dark.
    pub fn ground(&self, line: u32, place: &Exact) -> Mark {
        let (left, top, side) = self.corner(line, place);
        let all = Exact::new(left, top, left + side, top + side);
        Mark::Area {
            place: all.intersect(*place),
            color: Color::WHITE,
            radius: 0.0,
        }
    }

    /// The corner of the whole picture, if this line of it is here, and its side.
    fn corner(&self, line: u32, place: &Exact) -> (f64, f64, f64) {
        let side = f64::from(self.sides(place.width() as i32).1);
        let left = (place.x0 + (place.width() - side) / 2.0).round();
        (left, place.y0 - f64::from(line) * place.height(), side)
    }

    /// The dark squares that begin in this line.
    pub fn marks(&self, line: u32, place: &Exact) -> Vec<Mark> {
        let (left, top, _) = self.corner(line, place);
        let square = f64::from(self.sides(place.width() as i32).0);
        let mut marks = Vec::new();
        for y in 0..self.size {
            let y0 = top + f64::from(y + AROUND) * square;
            if !(place.y0..place.y1).contains(&y0) {
                continue;
            }
            let row = &self.dark[(y * self.size) as usize..][..self.size as usize];
            let mut x = 0;
            for same in row.chunk_by(|a, b| a == b) {
                let x0 = left + f64::from(x + AROUND) * square;
                x += same.len() as i32;
                if same[0] {
                    let x1 = left + f64::from(x + AROUND) * square;
                    marks.push(Mark::Area {
                        place: Exact::new(x0, y0, x1, y0 + square),
                        color: Color::BLACK,
                        radius: 0.0,
                    });
                }
            }
        }
        marks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each square is in exactly one line, so nothing is missing where two lines meet.
    #[test]
    fn all_lines_together_are_the_whole_picture() {
        let text = "abcdefghijklmnopqrstuvwxyz234567".repeat(12);
        let qr = Qr::new(&text).unwrap();
        let code = QrCode::encode_text(&text.to_uppercase(), QrCodeEcc::Low).unwrap();
        let (width, height) = (452, 34);
        let (square, _) = qr.sides(width);
        let mut dark = std::collections::BTreeSet::new();
        for line in 0..qr.lines(width, height) {
            let top = f64::from(line as i32 * height);
            let place = Exact::new(0.0, top, width.into(), top + f64::from(height));
            let (left, _, _) = qr.corner(line, &place);
            for mark in qr.marks(line, &place) {
                let Mark::Area { place, .. } = mark else {
                    panic!("{mark:?}");
                };
                let at = |it: f64| (it / f64::from(square)) as i32 - AROUND;
                let y = at(place.y0);
                for x in at(place.x0 - left)..at(place.x1 - left) {
                    assert!(dark.insert((x, y)), "twice: {x} {y}");
                }
            }
        }
        let all = (0..code.size()).flat_map(|y| (0..code.size()).map(move |x| (x, y)));
        let expected = all.filter(|&(x, y)| code.get_module(x, y)).collect();
        assert_eq!(dark, expected);
        assert!(Qr::new(&"a".repeat(10_000)).is_none());
    }
}
