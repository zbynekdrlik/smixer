//! Pictures as pixels: laid on each other, and made into a JPEG.

use crate::{Area, WindowError};

/// Four bytes for each pixel, as Windows has them: blue, green, red, and one
/// that means nothing here.
pub(crate) const PIXEL: usize = 4;

/// What is behind a menu that sticks out of the window: a dark grey.
const NOTHING: [u8; PIXEL] = [0x20, 0x20, 0x20, 0xff];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Raster {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Row after row from the top, without anything between them.
    pub(crate) pixels: Vec<u8>,
}

impl Raster {
    /// The same picture, `width` x `height` large: each pixel is the mean of
    /// what it covers.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn sized(self, width: u32, height: u32) -> Self {
        if (self.width, self.height) == (width, height) || self.pixels.is_empty() {
            return self;
        }
        let across = covered(self.width, width);
        let rows: Vec<Vec<u64>> = self
            .pixels
            .chunks_exact(self.width as usize * PIXEL)
            .map(|row| {
                let mut sums = Vec::with_capacity(across.len() * PIXEL);
                for from in &across {
                    sums.extend((0..PIXEL).map(|part| {
                        let of =
                            |(at, much): &(usize, u64)| u64::from(row[at * PIXEL + part]) * much;
                        from.iter().map(of).sum::<u64>()
                    }));
                }
                sums
            })
            .collect();
        let all = u64::from(self.width) * u64::from(self.height);
        let mut pixels = Vec::with_capacity(width as usize * height as usize * PIXEL);
        for from in covered(self.height, height) {
            pixels.extend((0..across.len() * PIXEL).map(|at| {
                let sum: u64 = from.iter().map(|(row, much)| rows[*row][at] * much).sum();
                ((sum + all / 2) / all) as u8
            }));
        }
        Self {
            width,
            height,
            pixels,
        }
    }
}

/// Which of `from` pixels lie under each of `to` in the same length, and how
/// much of them does. All of them together are `from`.
fn covered(from: u32, to: u32) -> Vec<Vec<(usize, u64)>> {
    let (from, to) = (u64::from(from), u64::from(to));
    (0..to)
        .map(|nth| {
            let (left, right) = (nth * from, (nth + 1) * from);
            (left / to..right.div_ceil(to))
                .map(|at| {
                    let much = right.min((at + 1) * to) - left.max(at * to);
                    (at as usize, much)
                })
                .collect()
        })
        .collect()
}

/// Lays the parts on each other, each at its place on the desktop, the last one
/// on top. The area is the one the picture shows.
pub(crate) fn lay(parts: &[(Area, Raster)]) -> Option<(Area, Raster)> {
    let whole = parts
        .iter()
        .map(|(area, _)| *area)
        .reduce(|whole, area| whole.with(&area))?;
    let mut pixels = NOTHING.repeat(whole.width as usize * whole.height as usize);
    for (area, raster) in parts.iter().filter(|(_, raster)| raster.width > 0) {
        let left = area.left.abs_diff(whole.left) as usize * PIXEL;
        let top = area.top.abs_diff(whole.top) as usize;
        let length = raster.width as usize * PIXEL;
        let rows = pixels.chunks_exact_mut(whole.width as usize * PIXEL);
        for (row, from) in rows.skip(top).zip(raster.pixels.chunks_exact(length)) {
            if let Some(to) = row.get_mut(left..left + length) {
                to.copy_from_slice(from);
            }
        }
    }
    let raster = Raster {
        width: whole.width,
        height: whole.height,
        pixels,
    };
    Some((whole, raster))
}

/// The raster as a JPEG of `quality`, 1 to 100.
pub(crate) fn jpeg(raster: &Raster, quality: u8) -> Result<Vec<u8>, WindowError> {
    let side = |length: u32| {
        u16::try_from(length)
            .map_err(|_| WindowError::NoPicture(format!("{length} pixels are too many for a JPEG")))
    };
    let (width, height) = (side(raster.width)?, side(raster.height)?);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, quality)
        .encode(&raster.pixels, width, height, jpeg_encoder::ColorType::Bgra)
        .map_err(|error| WindowError::NoPicture(error.to_string()))?;
    Ok(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; PIXEL] = [0, 0, 0xff, 0xff];
    const BLUE: [u8; PIXEL] = [0xff, 0, 0, 0xff];

    fn plain(width: u32, height: u32, colour: [u8; PIXEL]) -> Raster {
        Raster {
            width,
            height,
            pixels: colour.repeat((width * height) as usize),
        }
    }

    fn at(left: i32, top: i32, raster: Raster) -> (Area, Raster) {
        let area = Area {
            left,
            top,
            width: raster.width,
            height: raster.height,
        };
        (area, raster)
    }

    /// The colours, a letter for each.
    fn letters(raster: &Raster) -> Vec<String> {
        let letter = |pixel: &[u8; PIXEL]| match *pixel {
            RED => 'r',
            BLUE => 'b',
            NOTHING => '.',
            _ => '?',
        };
        raster
            .pixels
            .chunks_exact(raster.width as usize * PIXEL)
            .map(|row| row.as_chunks::<PIXEL>().0.iter().map(letter).collect())
            .collect()
    }

    #[test]
    fn each_pixel_of_a_smaller_picture_is_the_mean_of_what_it_covers() {
        assert_eq!(
            covered(5, 4),
            [
                vec![(0, 4), (1, 1)],
                vec![(1, 3), (2, 2)],
                vec![(2, 2), (3, 3)],
                vec![(3, 1), (4, 4)],
            ]
        );
        let grey = |parts: &[u8]| parts.iter().flat_map(|part| [*part; PIXEL]).collect();
        let row = |parts: &[u8]| Raster {
            width: parts.len() as u32,
            height: 1,
            pixels: grey(parts),
        };
        let column = |parts: &[u8]| Raster {
            width: 1,
            height: parts.len() as u32,
            pixels: grey(parts),
        };
        let (large, small) = ([0, 100, 200, 200, 50], [20, 140, 200, 80]);
        assert_eq!(row(&large).sized(4, 1), row(&small));
        assert_eq!(column(&large).sized(1, 4), column(&small));
        // Halves go up.
        assert_eq!(row(&[1, 2]).sized(1, 1), row(&[2]));

        let same = plain(3, 2, RED);
        assert_eq!(same.clone().sized(3, 2), same);
        assert_eq!(plain(5, 5, BLUE).sized(4, 3), plain(4, 3, BLUE));
        let nothing = plain(0, 0, BLUE);
        assert_eq!(nothing.clone().sized(4, 3), nothing);
    }

    #[test]
    fn a_window_alone_is_the_picture() {
        let window = at(-5, 7, plain(3, 2, RED));
        assert_eq!(lay(std::slice::from_ref(&window)), Some(window));
        assert_eq!(lay(&[]), None);
    }

    #[test]
    fn a_menu_lies_on_the_window_and_the_picture_grows_with_it() {
        let window = || at(10, 10, plain(4, 3, RED));
        let menu = |left, top| at(left, top, plain(2, 2, BLUE));

        let (area, picture) = lay(&[window(), menu(11, 11)]).unwrap();
        assert_eq!(area, window().0);
        assert_eq!(letters(&picture), ["rrrr", "rbbr", "rbbr"]);

        let (area, picture) = lay(&[window(), menu(8, 12)]).unwrap();
        assert_eq!((area.left, area.top), (8, 10));
        assert_eq!((area.width, area.height), (6, 4));
        assert_eq!(letters(&picture), ["..rrrr", "..rrrr", "bbrrrr", "bb...."]);

        let (area, picture) = lay(&[window(), menu(12, 9)]).unwrap();
        assert_eq!((area.left, area.top), (10, 9));
        assert_eq!(letters(&picture), ["..bb", "rrbb", "rrrr", "rrrr"]);
    }

    #[test]
    fn an_empty_part_is_nothing() {
        let parts = [at(0, 0, plain(2, 1, RED)), at(1, 0, plain(0, 0, BLUE))];
        assert_eq!(letters(&lay(&parts).unwrap().1), ["rr"]);
    }

    #[test]
    fn the_jpeg_has_the_size_and_the_colours() {
        let bytes = jpeg(&plain(32, 16, RED), 90).unwrap();
        let mut decoder = jpeg_decoder::Decoder::new(&*bytes);
        let pixels = decoder.decode().unwrap();
        let info = decoder.info().unwrap();
        assert_eq!((info.width, info.height), (32, 16));
        for pixel in pixels.as_chunks::<3>().0 {
            assert!(
                pixel[0] > 240 && pixel[1] < 15 && pixel[2] < 15,
                "{pixel:?}"
            );
        }
    }

    #[test]
    fn what_no_jpeg_can_hold_is_refused() {
        let error = jpeg(&plain(65_536, 1, RED), 60).unwrap_err();
        assert!(error.to_string().contains("65536 pixels"), "{error}");
        assert!(jpeg(&plain(0, 0, RED), 60).is_err());
    }
}
