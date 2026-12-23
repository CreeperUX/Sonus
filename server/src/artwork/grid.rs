//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! The cover of a playlist that has none of its own (`core/artwork/playlist_cover.go`, `resolve.go`): the covers of up to four
//! of its albums, each cut to its middle square, side by side. The albums are drawn at random, so two servers make two
//! covers of the same playlist.

use image::codecs::png::PngEncoder;
use image::imageops::{self, FilterType};
use image::{ExtendedColorType, ImageEncoder, RgbaImage};

/// `PlaylistGridSamples`.
pub const ALBUMS: usize = 4;
/// Half of `tileSize`: a tile's side.
const TILE: u32 = 300;
/// The whole one's: a pixel less than two tiles, as Navidrome makes it.
const SIDE: u32 = 2 * TILE - 1;

/// `decodeTile`, `fillCenter`: the middle square of a picture. None: it cannot be decoded, or says it is too large.
pub fn tile(bytes: &[u8]) -> Option<RgbaImage> {
    let picture = crate::library::resize::decode(bytes)?.to_rgba8();
    let side = picture.width().min(picture.height());
    let (x, y) = ((picture.width() - side) / 2, (picture.height() - side) / 2);
    let middle = imageops::crop_imm(&picture, x, y, side, side).to_image();
    Some(imageops::resize(&middle, TILE, TILE, FilterType::CatmullRom))
}

/// `assembleTiles`: the cover, a PNG. Two or three tiles are repeated to four, a single one stays by itself. None: no tile.
pub fn assemble(tiles: &[RgbaImage]) -> Option<Vec<u8>> {
    let at = |n: usize| &tiles[n];
    let four = match tiles.len() {
        0 => return None,
        1 => return png(at(0)),
        2 => [at(0), at(1), at(1), at(0)],
        3 => [at(0), at(1), at(2), at(0)],
        _ => [at(0), at(1), at(2), at(3)],
    };
    let mut whole = RgbaImage::new(SIDE, SIDE);
    for (n, tile) in four.into_iter().enumerate() {
        let n = n as i64;
        imageops::replace(&mut whole, tile, n % 2 * i64::from(TILE), n / 2 * i64::from(TILE));
    }
    png(&whole)
}

fn png(picture: &RgbaImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    PngEncoder::new(&mut out).write_image(picture, picture.width(), picture.height(), ExtendedColorType::Rgba8).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba};
    use std::io::Cursor;

    fn plain(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        RgbaImage::from_pixel(width, height, Rgba(colour)).write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn four_covers_side_by_side() {
        let (red, green, blue) = ([255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]);
        let tiles = [red, green, blue].map(|colour| tile(&plain(40, 90, colour)).unwrap());
        assert_eq!(tiles[0].dimensions(), (300, 300));
        let corners = |tiles: &[RgbaImage]| {
            let whole = image::load_from_memory(&assemble(tiles).unwrap()).unwrap().to_rgba8();
            assert_eq!(whole.dimensions(), (599, 599));
            [(10, 10), (590, 10), (10, 590), (590, 590)].map(|(x, y)| whole.get_pixel(x, y).0)
        };
        assert_eq!(corners(&tiles), [red, green, blue, red]);
        assert_eq!(corners(&tiles[..2]), [red, green, green, red]);
        let alone = image::load_from_memory(&assemble(&tiles[..1]).unwrap()).unwrap();
        assert_eq!((alone.width(), alone.height()), (300, 300));
        assert_eq!(assemble(&[]), None);
        assert!(tile(b"no picture").is_none());
        // the middle of a wide one
        let mut wide = RgbaImage::from_pixel(300, 100, Rgba(red));
        imageops::replace(&mut wide, &RgbaImage::from_pixel(100, 100, Rgba(blue)), 100, 0);
        let mut out = Cursor::new(Vec::new());
        wide.write_to(&mut out, ImageFormat::Png).unwrap();
        assert_eq!(tile(out.get_ref()).unwrap().get_pixel(5, 150).0, blue);
    }
}
