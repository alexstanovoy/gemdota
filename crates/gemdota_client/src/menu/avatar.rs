//! The pictures of players: what a service takes for one, and how the menu draws them.
use gemdota_draw::{FilmPicture, ResidencyKey};
use gemdota_ui::Image;
use miniz_oxide::{
    DataFormat, MZFlush, MZStatus,
    inflate::stream::{InflateState, inflate},
};
use std::{fmt, sync::Arc};

/// How many pixels an avatar is wide and high.
pub const AVATAR_SIDE: usize = gemdota_coordinator::AVATAR_SIDE as usize;
/// The longest file that a service takes.
pub const MAX_AVATAR_BYTES: usize = gemdota_coordinator::MAX_AVATAR_BYTES;
/// The longest file that a player can choose. What is not of the picture in it is left out.
pub const MAX_PICTURE_BYTES: usize = 4 << 20;

/// The name under which the menu finds [`sheet`].
pub(crate) const SHEET: &str = "avatars";
const CELL: usize = 128;
const COLUMNS: usize = 4;
const ROWS: usize = 3;
/// How many avatars can be on the screen.
pub(super) const CELLS: usize = COLUMNS * ROWS;

/// A still PNG of [`AVATAR_SIDE`] squared pixels in no more than [`MAX_AVATAR_BYTES`], with nothing in it but the
/// picture: no text, no profile and no place where it was taken.
#[derive(Clone, PartialEq, Eq)]
pub struct Avatar {
    png: Arc<[u8]>,
    rgba: Arc<[u8]>,
}

impl fmt::Debug for Avatar {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Avatar({} bytes)", self.png.len())
    }
}

impl Avatar {
    /// Makes an avatar of a picture that is of the right size and kind already.
    #[must_use]
    pub fn from_picture(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_PICTURE_BYTES {
            return None;
        }
        let parts = parts(bytes)?;
        let whole = parts.iter().map(|part| part.whole);
        let png = [&SIGNATURE[..]]
            .into_iter()
            .chain(whole)
            .collect::<Vec<_>>()
            .concat();
        if png.len() > MAX_AVATAR_BYTES {
            return None;
        }
        Some(Self {
            png: png.into(),
            rgba: decode(&parts)?.into(),
        })
    }

    /// The file, as services take it.
    #[must_use]
    pub fn png(&self) -> &[u8] {
        &self.png
    }
}

const SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

/// A chunk of a PNG.
#[derive(Clone, Copy)]
struct Part<'a> {
    kind: [u8; 4],
    data: &'a [u8],
    /// With its length, kind and checksum.
    whole: &'a [u8],
}

/// The parts of a still picture that are needed to draw it. Comments, profiles, the place where it was taken
/// and whatever else a file tells are left out.
fn parts(bytes: &[u8]) -> Option<Vec<Part<'_>>> {
    let mut rest = bytes.strip_prefix(&SIGNATURE)?;
    let mut parts = Vec::new();
    loop {
        let length = u32::from_be_bytes(*rest.first_chunk()?) as usize;
        let whole = rest.get(..length.checked_add(12)?)?;
        let (told, checksum) = whole[4..].split_last_chunk()?;
        if crc32(told) != u32::from_be_bytes(*checksum) {
            return None;
        }
        let (&kind, data) = told.split_first_chunk()?;
        match &kind {
            // Services take no such part without data, and none with data at the end, which nobody would see.
            b"PLTE" | b"tRNS" if data.is_empty() => return None,
            b"IEND" if !data.is_empty() => return None,
            b"IHDR" | b"PLTE" | b"tRNS" | b"IDAT" | b"IEND" => {
                parts.push(Part { kind, data, whole })
            }
            // The picture moves.
            b"acTL" => return None,
            // A small letter says that a picture can be drawn without this part.
            [first, ..] if first.is_ascii_lowercase() => {}
            _ => return None,
        }
        if kind == *b"IEND" {
            return Some(parts);
        }
        rest = &rest[whole.len()..];
    }
}

/// The checksum of a part, whose polynomial is x^32 and the sum of these powers of x.
fn crc32(bytes: &[u8]) -> u32 {
    const POWERS: [u32; 14] = [0, 1, 2, 4, 5, 7, 8, 10, 11, 12, 16, 22, 23, 26];
    // The lowest power is in the highest bit.
    let polynomial = POWERS.iter().fold(0, |sum, power| sum | 1 << (31 - power));
    let bit = |sum: u32, _| (sum >> 1) ^ (polynomial & (sum & 1).wrapping_neg());
    let byte = |sum: u32, byte: &u8| (0..8).fold(sum ^ u32::from(*byte), bit);
    !bytes.iter().fold(!0_u32, byte)
}

/// The data of the first part, if it is of this kind, and the parts after it.
fn take<'a, 'b>(parts: &'b [Part<'a>], kind: &[u8; 4]) -> (&'a [u8], &'b [Part<'a>]) {
    match parts {
        [first, rest @ ..] if first.kind == *kind => (first.data, rest),
        _ => (&[], parts),
    }
}

/// The pixels, four sRGB bytes each, of a picture with 8 bits a sample that is not interlaced. Whatever the file
/// says, no more is allocated for it than an avatar takes.
fn decode(parts: &[Part<'_>]) -> Option<Vec<u8>> {
    let (header, rest) = take(parts, b"IHDR");
    let (palette, rest) = take(rest, b"PLTE");
    let (clear, rest) = take(rest, b"tRNS");
    let (_end, pixels) = rest.split_last()?;
    if pixels.iter().any(|part| part.kind != *b"IDAT") {
        return None;
    }
    let (sides, &[8, colour, 0, 0, 0]) = header.split_first_chunk::<8>()? else {
        return None;
    };
    if *sides.as_chunks::<4>().0 != [(AVATAR_SIDE as u32).to_be_bytes(); 2] {
        return None;
    }
    let (colours, is_rest_empty) = (palette.as_chunks::<3>().0, palette.len() % 3 == 0);
    let has_palette = !colours.is_empty() && is_rest_empty && colours.len() <= 256;
    let (channels, is_palette_right, is_clear_right) = match colour {
        0 => (1, palette.is_empty(), matches!(clear, [] | [0, _])),
        2 => (
            3,
            palette.is_empty() || has_palette,
            matches!(clear, [] | [0, _, 0, _, 0, _]),
        ),
        3 => (1, has_palette, clear.len() <= colours.len()),
        4 => (2, palette.is_empty(), clear.is_empty()),
        6 => (4, palette.is_empty() || has_palette, clear.is_empty()),
        _ => return None,
    };
    if !is_palette_right || !is_clear_right {
        return None;
    }
    let packed: Vec<u8> = pixels.iter().flat_map(|part| part.data).copied().collect();
    let samples = unfilter(
        &unpack(&packed, AVATAR_SIDE * (1 + AVATAR_SIDE * channels))?,
        channels,
    )?;
    let seen = |is_clear: bool| if is_clear { 0 } else { 255 };
    let mut rgba = Vec::with_capacity(4 * AVATAR_SIDE * AVATAR_SIDE);
    for pixel in samples.chunks_exact(channels) {
        rgba.extend(match *pixel {
            [index] if colour == 3 => {
                let [red, green, blue] = *colours.get(usize::from(index))?;
                let alpha = clear.get(usize::from(index)).copied().unwrap_or(255);
                [red, green, blue, alpha]
            }
            [grey] => [grey, grey, grey, seen(clear == [0, grey])],
            [grey, alpha] => [grey, grey, grey, alpha],
            [red, green, blue] => [red, green, blue, seen(clear == [0, red, 0, green, 0, blue])],
            [red, green, blue, alpha] => [red, green, blue, alpha],
            _ => return None,
        });
    }
    Some(rgba)
}

/// What is packed, if it is one stream that has this length exactly.
fn unpack(packed: &[u8], length: usize) -> Option<Vec<u8>> {
    let mut lines = vec![0; length];
    let mut state = InflateState::new_boxed(DataFormat::Zlib);
    let done = inflate(&mut state, packed, &mut lines, MZFlush::Finish);
    let is_whole = done.status == Ok(MZStatus::StreamEnd)
        && done.bytes_written == length
        && done.bytes_consumed == packed.len();
    is_whole.then_some(lines)
}

/// The samples of the lines. The first byte of each says from which of its neighbours a sample is told as a
/// difference.
fn unfilter(lines: &[u8], channels: usize) -> Option<Vec<u8>> {
    let width = AVATAR_SIDE * channels;
    // Over the first line is a line of nothing.
    let mut samples = vec![0; width];
    samples.reserve_exact(AVATAR_SIDE * width);
    for line in lines.chunks_exact(1 + width) {
        for at in 0..width {
            let here = samples.len();
            let above = samples[here - width];
            let [left, corner] = if at < channels {
                [0; 2]
            } else {
                [samples[here - channels], samples[here - width - channels]]
            };
            let told = match line[0] {
                0 => 0,
                1 => left,
                2 => above,
                3 => u8::midpoint(left, above),
                4 => nearest(left, above, corner),
                _ => return None,
            };
            samples.push(line[1 + at].wrapping_add(told));
        }
    }
    samples.drain(..width);
    Some(samples)
}

/// Which of the three is nearest to left + above - corner. The first of them wins.
fn nearest(left: u8, above: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, above, corner].map(i32::from);
    let apart = [(b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs()];
    if apart[0] <= apart[1] && apart[0] <= apart[2] {
        left
    } else if apart[1] <= apart[2] {
        above
    } else {
        corner
    }
}

/// One picture with every avatar in its cell, half as large as they are.
pub(super) fn sheet<'a>(avatars: impl Iterator<Item = (usize, &'a Avatar)>) -> FilmPicture {
    let width = COLUMNS * CELL;
    let mut pixels = vec![0; width * ROWS * CELL * 4];
    for (cell, avatar) in avatars.filter(|(cell, _)| *cell < CELLS) {
        let corner = (cell / COLUMNS * width + cell % COLUMNS) * CELL;
        for place in 0..CELL * CELL {
            let (x, y) = (place % CELL, place / CELL);
            let target = (corner + y * width + x) * 4;
            let mean = four_to_one(&avatar.rgba, [2 * x, 2 * y]);
            pixels[target..target + 4].copy_from_slice(&mean);
        }
    }
    let key = ResidencyKey::from_tagged(SHEET.as_bytes(), &pixels);
    FilmPicture {
        size: [width as u32, (ROWS * CELL) as u32],
        key,
        pixels: pixels.into(),
    }
}

/// The mean of a pixel, its neighbour and the two below them. A colour counts for as much as can be seen of
/// it: what is clear has one too, and would tint the edge of what is not.
fn four_to_one(rgba: &[u8], [x, y]: [usize; 2]) -> [u8; 4] {
    let four = [[0, 0], [1, 0], [0, 1], [1, 1]].map(|[dx, dy]| {
        let at = ((y + dy) * AVATAR_SIDE + x + dx) * 4;
        std::array::from_fn::<_, 4, _>(|channel| u32::from(rgba[at + channel]))
    });
    let seen: u32 = four.iter().map(|pixel| pixel[3]).sum();
    std::array::from_fn(|channel| {
        let mean = if channel == 3 {
            seen / 4
        } else {
            let sum: u32 = four.iter().map(|pixel| pixel[channel] * pixel[3]).sum();
            sum / seen.max(1)
        };
        mean as u8
    })
}

/// A cell of the sheet, for the menu.
pub(super) fn image(cell: usize) -> Option<Image> {
    let place = [cell % COLUMNS, cell / COLUMNS];
    let edge = |place: usize, count: usize| (place * 65536 / count) as u32;
    let ends = |more: usize| [edge(place[0] + more, COLUMNS), edge(place[1] + more, ROWS)];
    let ([left, top], [right, bottom]) = (ends(0), ends(1));
    Image::live(SHEET, [CELL as u16; 2], [left, top, right, bottom])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of a picture whose samples all differ from their neighbours.
    fn file(
        side: usize,
        shape: impl FnOnce(&mut png::Encoder<'_, &mut Vec<u8>>) -> usize,
    ) -> Vec<u8> {
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, side as u32, side as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let bytes = shape(&mut encoder);
        let samples = (0..side * side * bytes)
            .map(|at| (at % (side * bytes) / 3 + at / (side * bytes)) as u8 / 4);
        let samples: Vec<u8> = samples.collect();
        let mut writer = encoder.write_header().expect("a header");
        writer.write_image_data(&samples).expect("pixels");
        writer.finish().expect("an end");
        file
    }

    fn plain() -> Vec<u8> {
        file(AVATAR_SIDE, |_| 3)
    }

    /// The pixels as the library of the format has them.
    fn expected(file: &[u8]) -> Vec<u8> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(file));
        decoder.set_transformations(png::Transformations::EXPAND);
        let mut reader = decoder.read_info().expect("a picture");
        let mut samples = vec![0; reader.output_buffer_size().expect("a size")];
        let shape = reader.next_frame(&mut samples).expect("pixels");
        let pixels = samples.chunks_exact(shape.color_type.samples());
        let to_rgba = |pixel: &[u8]| match *pixel {
            [grey] => [grey, grey, grey, 255],
            [grey, alpha] => [grey, grey, grey, alpha],
            [red, green, blue] => [red, green, blue, 255],
            [red, green, blue, alpha] => [red, green, blue, alpha],
            _ => panic!("a pixel of {} samples", pixel.len()),
        };
        pixels.flat_map(to_rgba).collect()
    }

    #[test]
    fn a_plain_picture_is_sent_as_it_is() {
        let file = plain();
        let avatar = Avatar::from_picture(&file).expect("an avatar");
        assert_eq!(avatar.png(), file);
    }

    #[test]
    fn pictures_of_every_kind_have_the_pixels_that_the_library_of_the_format_reads() {
        use png::{ColorType, Filter};
        type Clear = Option<&'static [u8]>;
        let kinds: [(ColorType, usize, Clear); 8] = [
            (ColorType::Grayscale, 1, None),
            (ColorType::Grayscale, 1, Some(&[0, 9])),
            (ColorType::GrayscaleAlpha, 2, None),
            (ColorType::Rgb, 3, None),
            (ColorType::Rgb, 3, Some(&[0, 0, 0, 0, 0, 0])),
            (ColorType::Rgba, 4, None),
            (ColorType::Indexed, 1, None),
            (ColorType::Indexed, 1, Some(&[0, 80, 200])),
        ];
        let filters = [
            Filter::NoFilter,
            Filter::Sub,
            Filter::Up,
            Filter::Avg,
            Filter::Paeth,
            Filter::Adaptive,
        ];
        for (colour, channels, clear) in kinds {
            for filter in filters {
                let file = file(AVATAR_SIDE, |encoder| {
                    encoder.set_color(colour);
                    encoder.set_filter(filter);
                    if colour == ColorType::Indexed {
                        encoder.set_palette(
                            (0..=255)
                                .flat_map(|at| [at, 255 - at, 7])
                                .collect::<Vec<u8>>(),
                        );
                    }
                    if let Some(clear) = clear {
                        encoder.set_trns(clear);
                    }
                    channels
                });
                let avatar =
                    Avatar::from_picture(&file).unwrap_or_else(|| panic!("{colour:?} {filter:?}"));
                let is_same = avatar.rgba[..] == expected(&file);
                assert!(is_same, "{colour:?} {filter:?} {clear:?}");
            }
        }
    }

    /// Whoever chooses a photograph does not mean to tell where it was taken.
    #[test]
    fn nothing_but_the_picture_is_sent() {
        let mut told = file(AVATAR_SIDE, |encoder| {
            let comment = encoder.add_text_chunk("Comment".to_owned(), "taken at home".to_owned());
            comment.expect("a comment");
            encoder.set_source_gamma(png::ScaledFloat::new(0.5));
            3
        });
        told.extend(b"and after the end of it");
        let avatar = Avatar::from_picture(&told).expect("an avatar");
        assert_eq!(avatar.png(), plain());
    }

    #[test]
    fn what_is_no_avatar_is_turned_down() {
        let whole = plain();
        let mut damaged = whole.clone();
        damaged[60] ^= 0xff;
        let mut large = Vec::new();
        let side = AVATAR_SIDE as u32;
        let encoder = png::Encoder::new(&mut large, side, side);
        let mut writer = encoder.write_header().expect("a header");
        let next = |lot: &u32| Some(lot.wrapping_mul(1_664_525).wrapping_add(1_013_904_223));
        let grain = std::iter::successors(Some(1), next).map(|lot| (lot >> 24) as u8);
        let grain: Vec<u8> = grain.take(AVATAR_SIDE * AVATAR_SIDE).collect();
        writer.write_image_data(&grain).expect("pixels");
        drop(writer);
        assert!(large.len() > MAX_AVATAR_BYTES);
        let deep = file(AVATAR_SIDE, |encoder| {
            encoder.set_depth(png::BitDepth::Sixteen);
            6
        });
        let moving = file(AVATAR_SIDE, |encoder| {
            encoder.set_animated(1, 0).expect("a moving picture");
            3
        });
        // The same picture with a part put in before the last, or with something in the last.
        let end = whole.len() - 12;
        let with = |kind: &[u8; 4], data: &[u8]| {
            let told = [&kind[..], data].concat();
            let length = (data.len() as u32).to_be_bytes();
            [&length[..], &told, &crc32(&told).to_be_bytes()].concat()
        };
        let hiding = [&whole[..end], &with(b"IEND", b"HOME-ADDRESS 5 Elm Street")].concat();
        let after_header = |part: Vec<u8>| [&whole[..33], &part, &whole[33..]].concat();
        let without_colours = after_header(with(b"PLTE", b""));
        let without_clear = after_header(with(b"tRNS", b""));
        for (what, file) in [
            ("a text in the part that ends it", &hiding[..]),
            ("a palette without colours", &without_colours),
            ("a list of clear colours without any", &without_clear),
            ("half of a file", &whole[..whole.len() / 2]),
            ("a damaged file", &damaged),
            ("too small", &file(255, |_| 3)),
            ("too large", &file(512, |_| 3)),
            ("too many bytes", &large),
            ("16 bits a sample", &deep),
            ("a moving picture", &moving),
            ("another format", b"GIF89a"),
            ("nothing", b""),
            ("far too long", &vec![0; MAX_PICTURE_BYTES + 1]),
        ] {
            assert_eq!(Avatar::from_picture(file), None, "{what}");
        }
    }

    /// Files whose checksums are right and whose parts are anything.
    #[test]
    fn no_file_whatever_is_in_it_stops_the_game() {
        let whole = file(AVATAR_SIDE, |encoder| {
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_palette(vec![90; 768]);
            encoder.set_trns(vec![1, 2, 3]);
            1
        });
        let mut lot = 1_u32;
        let mut draw = |below: usize| {
            lot = lot.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (lot >> 8) as usize % below
        };
        let mut taken = 0;
        for _ in 0..500 {
            let mut parts = parts(&whole).expect("parts");
            let count = parts.len();
            match draw(3) {
                0 => parts.swap(draw(count), draw(count)),
                1 => drop(parts.remove(draw(count))),
                _ => {}
            }
            let mut made = SIGNATURE.to_vec();
            for part in &parts {
                let mut told = [&part.kind[..], part.data].concat();
                if draw(3) == 0 {
                    let at = draw(told.len().min(40));
                    told[at] = draw(256) as u8;
                }
                if draw(6) == 0 {
                    told.truncate(4 + draw(told.len() - 3));
                }
                made.extend((told.len() as u32 - 4).to_be_bytes());
                made.extend(&told);
                made.extend(crc32(&told).to_be_bytes());
            }
            taken += usize::from(Avatar::from_picture(&made).is_some());
        }
        assert!((1..500).contains(&taken), "{taken} of 500 were taken");
    }

    /// Around a cut-out picture are clear pixels, and those have a colour as well.
    #[test]
    fn what_is_clear_does_not_tint_the_edge_of_what_is_not() {
        let mut rgba = vec![0; 4 * AVATAR_SIDE * AVATAR_SIDE];
        for (at, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = if at % 2 == 0 {
                [200, 100, 50, 255]
            } else {
                [0, 255, 0, 0]
            };
        }
        assert_eq!(four_to_one(&rgba, [0, 0]), [200, 100, 50, 127]);
        let clear = [0, 255, 0, 0].repeat(AVATAR_SIDE * AVATAR_SIDE);
        assert_eq!(four_to_one(&clear, [0, 0])[3], 0);
    }

    #[test]
    fn every_avatar_has_a_cell_of_its_own_in_the_sheet() {
        let solid = |value: u8| Avatar {
            png: Arc::from([]),
            rgba: vec![value; 4 * AVATAR_SIDE * AVATAR_SIDE].into(),
        };
        let avatars = [(0, solid(10)), (5, solid(20)), (CELLS - 1, solid(30))];
        let sheet = sheet(avatars.iter().map(|(cell, avatar)| (*cell, avatar)));
        let width = sheet.size[0] as usize;
        let value_at = |cell: usize| {
            let [x, y] = [cell % COLUMNS, cell / COLUMNS].map(|place| place * CELL + CELL / 2);
            sheet.pixels[(y * width + x) * 4]
        };
        let seen: Vec<u8> = (0..CELLS).map(value_at).collect();
        let mut wanted = vec![0; CELLS];
        (wanted[0], wanted[5], wanted[CELLS - 1]) = (10, 20, 30);
        assert_eq!(seen, wanted);
    }
}
