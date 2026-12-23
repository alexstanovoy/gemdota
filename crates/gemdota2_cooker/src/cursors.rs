//! The cursors of the installed game: `resource/cursor/cursor_NAME.bmp`, or `cursor_NAME_vsz0.bmp`
//! and on in growing sizes. Where one points stands in `cursor.res`, by the name of the file.
use crate::{Error, Result};
use gemdota2_assets::{CursorImage, CursorKind, MAX_CURSOR_SIDE};
use heatel::keyvalues::{Kv, parse_ordered, text};
use std::{
    fs::File,
    io::{ErrorKind, Read},
    path::Path,
};

const MAX_SIZES: usize = 8;
const MAX_FILE_BYTES: u64 = 256 << 10;

/// Every size of every cursor that the client shows. A picture larger than any cursor is left out.
pub fn cook_cursors(dota_dir: &Path) -> Result<Vec<CursorImage>> {
    let directory = dota_dir.join("resource/cursor");
    let Some(table) = read(&directory.join("cursor.res"))? else {
        return Ok(Vec::new());
    };
    let table = parse_ordered(text(&table)?)?;
    let mut images = Vec::new();
    for (kind, name) in CursorKind::FILES {
        let before = images.len();
        let name = format!("cursor_{name}");
        if let Some(file) = read(&directory.join(format!("{name}.bmp")))? {
            // Windows takes the `.ani` beside it. For a picture in one size `cursor.res` may still
            // tell the middle of a larger one.
            let spot = match read(&directory.join(format!("{name}.ani")))? {
                Some(animated) => animated_spot(&animated)?,
                None => table_spot(&table, &name),
            };
            images.extend(picture(kind, &file, spot)?);
        }
        for size in 0..MAX_SIZES {
            let name = format!("{name}_vsz{size}");
            let Some(file) = read(&directory.join(format!("{name}.bmp")))? else {
                break;
            };
            images.extend(picture(kind, &file, table_spot(&table, &name))?);
        }
        if images.len() == before {
            return Err(Error::Invalid("cursor without a picture"));
        }
    }
    images.iter().try_for_each(CursorImage::validate)?;
    Ok(images)
}

/// The start of a file, which is all that is looked at of one too large for a cursor.
fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// The point that `cursor.res` tells for a file, the corner if it tells none.
fn table_spot(table: &Kv, name: &str) -> [u16; 2] {
    let root = table.get("resource/cursor/cursor.res");
    let entry = root.and_then(|root| root.get(name));
    ["hotx", "hoty"].map(|axis| {
        let value = entry.and_then(|entry| entry.get(axis)?.as_str());
        value.and_then(|value| value.parse().ok()).unwrap_or(0)
    })
}

fn number<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N]> {
    let field = bytes
        .get(at..at + N)
        .and_then(|field| field.try_into().ok());
    field.ok_or(Error::Invalid("cursor file"))
}

/// The point of the first picture of a Windows cursor: the `icon` chunk holds a `.cur` file.
fn animated_spot(file: &[u8]) -> Result<[u16; 2]> {
    let chunk = file.windows(4).position(|tag| tag == b"icon");
    let cursor = chunk.ok_or(Error::Invalid("animated cursor"))? + 8;
    // A header of 6 bytes, then of the first picture its size, its colours and its point.
    let [x, y] = [cursor + 10, cursor + 12].map(|at| number(file, at).map(u16::from_le_bytes));
    Ok([x?, y?])
}

/// A square bitmap of 32 bits a pixel, or nothing if it is larger than a cursor.
fn picture(kind: CursorKind, file: &[u8], spot: [u16; 2]) -> Result<Option<CursorImage>> {
    let field = |at| number(file, at).map(u32::from_le_bytes);
    let [width, height] = [field(18)?, field(22)?];
    let is_plain =
        file.starts_with(b"BM") && u16::from_le_bytes(number(file, 28)?) == 32 && field(30)? == 0;
    if !is_plain || width != height || width == 0 {
        return Err(Error::Invalid("cursor bitmap"));
    }
    if width > u32::from(MAX_CURSOR_SIDE) {
        return Ok(None);
    }
    let side = width as usize;
    let start = field(10)? as usize;
    let pixels = file
        .get(start..)
        .and_then(|rows| rows.get(..side * side * 4));
    let pixels = pixels.ok_or(Error::Invalid("cursor bitmap"))?;
    // Rows go up in the file, and blue comes first.
    let rows = pixels.chunks_exact(side * 4).rev();
    let rgba = rows
        .flat_map(|row| row.as_chunks::<4>().0)
        .flat_map(|&[blue, green, red, alpha]| [red, green, blue, alpha])
        .collect();
    Ok(Some(CursorImage {
        kind,
        side: width as u16,
        spot,
        rgba,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_scratch::Scratch;

    /// The bitmap of a cursor of one colour.
    fn bitmap(side: u32, bits: u16) -> Vec<u8> {
        let mut file = b"BM".to_vec();
        file.extend([0; 8]);
        for field in [54, 40, side, side] {
            file.extend(field.to_le_bytes());
        }
        file.extend(1_u16.to_le_bytes());
        file.extend(bits.to_le_bytes());
        file.resize(54, 0);
        file.extend([1, 2, 3, 4].repeat((side * side) as usize));
        file
    }

    #[test]
    fn every_cursor_of_the_game_is_cooked_in_all_its_sizes_with_the_pixel_that_points() {
        let dota_dir = std::env::var_os("DOTA_DIR").expect("set DOTA_DIR");
        let images = cook_cursors(Path::new(&dota_dir)).expect("cook the cursors");
        let of_kind = |kind| {
            let images = images.iter().filter(move |image| image.kind == kind);
            images
                .map(|image| (image.side, image.spot))
                .collect::<Vec<_>>()
        };
        let corner = |sides: &[u16]| sides.iter().map(|&side| (side, [0, 0])).collect::<Vec<_>>();
        assert_eq!(of_kind(CursorKind::Default), corner(&[32, 48, 72, 96]));
        assert_eq!(of_kind(CursorKind::Dashboard), corner(&[32, 48, 72, 96]));
        // The largest picture of this one has 1280 pixels a side.
        assert_eq!(of_kind(CursorKind::Ally), corner(&[32, 48, 64]));
        assert!(
            CursorKind::FILES
                .iter()
                .all(|&(kind, _)| !of_kind(kind).is_empty())
        );
        let bytes: usize = images.iter().map(|image| image.rgba.len()).sum();
        assert!(bytes < 1 << 20, "{bytes} bytes of cursors");
    }

    #[test]
    fn a_bitmap_that_is_cut_short_or_has_no_cover_fails_the_cook() {
        let whole = bitmap(32, 32);
        let cooked = picture(CursorKind::Move, &whole, [3, 4]).expect("a whole one");
        let cooked = cooked.expect("not too large");
        assert_eq!((cooked.side, cooked.spot), (32, [3, 4]));
        assert_eq!(cooked.rgba[..4], [3, 2, 1, 4]);
        let cases = [
            &whole[..whole.len() - 1],
            &whole[..40],
            &bitmap(32, 24),
            b"",
        ];
        for broken in cases {
            let error = picture(CursorKind::Move, broken, [0, 0]).expect_err("a broken file");
            assert!(error.to_string().contains("cursor"), "{error}");
        }
        let large = picture(
            CursorKind::Move,
            &bitmap(u32::from(MAX_CURSOR_SIDE) + 1, 32),
            [0, 0],
        );
        assert_eq!(large.expect("a sound file"), None);
    }

    #[test]
    fn a_game_without_cursors_cooks_none_and_one_that_lacks_a_picture_fails() {
        let game = Scratch::new("cursors");
        assert_eq!(cook_cursors(game.path()).expect("nothing to cook"), []);
        let directory = game.join("resource/cursor");
        std::fs::create_dir_all(&directory).expect("make the directory");
        std::fs::write(
            directory.join("cursor.res"),
            "\"resource/cursor/cursor.res\" { }",
        )
        .expect("write the table");
        let error = cook_cursors(game.path()).expect_err("no picture");
        assert!(
            error.to_string().contains("cursor without a picture"),
            "{error}"
        );
    }
}
