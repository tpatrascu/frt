//! The last picture of a pane that nobody has looked at for a while, in half its width and height.
//! With it, the large buffers can be given back, and the pane still shows something at once when it
//! is visible again.

use crate::pane::Size;
use crate::place::Shown;

/// What a layer shows.
#[derive(Clone, Copy)]
pub enum Source<'a> {
    /// The lowest byte is red.
    Color(u32),
    /// Four bytes for each pixel, multiplied by their opacity. The app may change them meanwhile,
    /// which only spoils its own picture.
    Pixels { memory: &'a [u8], size: Size },
}

/// All layers in one picture of this size, from behind to the front. The pane has `points`.
pub fn reduce(
    points: (i32, i32),
    size: Size,
    background: u32,
    layers: &[(Shown, Source<'_>)],
) -> Vec<u8> {
    let mut picture = vec![0; size.bytes() as usize];
    picture
        .as_chunks_mut::<4>()
        .0
        .fill(background.to_le_bytes());
    let across = f64::from(points.0) / f64::from(size.width);
    let down = f64::from(points.1) / f64::from(size.height);
    for (shown, source) in layers {
        let (place, from) = (shown.place, shown.source);
        let step_x = from.width / f64::from(place.width);
        let step_y = from.height / f64::from(place.height);
        for (y, row) in picture
            .chunks_exact_mut(size.width as usize * 4)
            .enumerate()
        {
            let point_y = (y as f64 + 0.5) * down - f64::from(place.y);
            if !(0.0..f64::from(place.height)).contains(&point_y) {
                continue;
            }
            for (x, below) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let point_x = (x as f64 + 0.5) * across - f64::from(place.x);
                if !(0.0..f64::from(place.width)).contains(&point_x) {
                    continue;
                }
                let above = match source {
                    Source::Color(color) => color.to_le_bytes(),
                    Source::Pixels { memory, size } => {
                        let at = (from.x + point_x * step_x, from.y + point_y * step_y);
                        let half = (across * step_x / 4.0, down * step_y / 4.0);
                        average(memory, *size, at, half)
                    }
                };
                let through = 255 - u32::from(above[3]);
                for (below, above) in below.iter_mut().zip(above) {
                    let rest = (u32::from(*below) * through + 127) / 255;
                    *below = (u32::from(above) + rest).min(255) as u8;
                }
            }
        }
    }
    picture
}

/// Of four pixels around a place, so that thin lines do not disappear.
fn average(memory: &[u8], size: Size, at: (f64, f64), half: (f64, f64)) -> [u8; 4] {
    let mut sum = [0_u32; 4];
    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        // Converting cuts off what is below 0.
        let x = ((at.0 + dx * half.0) as usize).min(size.width as usize - 1);
        let y = ((at.1 + dy * half.1) as usize).min(size.height as usize - 1);
        let start = (y * size.width as usize + x) * 4;
        let pixel = memory.get(start..start + 4).unwrap_or(&[0; 4]);
        for (sum, value) in sum.iter_mut().zip(pixel) {
            *sum += u32::from(*value);
        }
    }
    sum.map(|sum| ((sum + 2) / 4) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::Area;

    const BACK: u32 = 0xff00_0000;

    fn shown(place: [i32; 4], source: [f64; 4]) -> Shown {
        let [x, y, width, height] = place;
        let place = Area {
            x,
            y,
            width,
            height,
        };
        let [x, y, width, height] = source;
        let source = Area {
            x,
            y,
            width,
            height,
        };
        Shown { place, source }
    }

    fn pixel(picture: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        picture.as_chunks::<4>().0[y * width + x]
    }

    #[test]
    fn a_picture_with_half_the_width_and_height_shows_the_same() {
        // Stripes of one pixel, black and white, at a scale of 1.
        let size = Size {
            width: 8,
            height: 4,
        };
        let mut memory = Vec::new();
        for at in 0..32 {
            let value = if at % 2 == 0 { 255 } else { 0 };
            memory.extend([value, value, value, 255]);
        }
        let memory = &memory[..];
        let stripes = Source::Pixels { memory, size };
        let half = Size {
            width: 10,
            height: 5,
        };
        let layers = [
            (shown([4, 2, 8, 4], [0.0, 0.0, 8.0, 4.0]), stripes),
            (
                shown([16, 0, 4, 10], [0.0, 0.0, 1.0, 1.0]),
                Source::Color(0x8000_0080),
            ),
        ];
        let picture = reduce((20, 10), half, BACK, &layers);
        assert_eq!(pixel(&picture, 10, 0, 0), [0, 0, 0, 255]);
        assert_eq!(pixel(&picture, 10, 3, 2), [128, 128, 128, 255], "grey");
        assert_eq!(pixel(&picture, 10, 6, 2), [0, 0, 0, 255], "beside it");
        assert_eq!(pixel(&picture, 10, 9, 4), [128, 0, 0, 255], "half red");
    }

    #[test]
    fn memory_of_another_size_shows_nothing_and_does_no_harm() {
        let source = Source::Pixels {
            memory: &[255; 8],
            size: Size {
                width: 100,
                height: 100,
            },
        };
        let size = Size {
            width: 2,
            height: 2,
        };
        let layers = [(shown([0, 0, 4, 4], [50.0, 50.0, 50.0, 50.0]), source)];
        let picture = reduce((4, 4), size, BACK, &layers);
        assert_eq!(pixel(&picture, 2, 1, 1), [0, 0, 0, 255]);
    }
}
