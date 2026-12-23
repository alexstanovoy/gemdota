//! Films made here bit by bit, so what they must look like follows from the standard alone.
use crate::{Decoder, Error, Film, Frame, MAX_FRAMES, MAX_SIDE, MAX_STEPS, Player, tables};
use std::sync::Arc;

/// The other side of `Bits` (RFC 6386, 7.3).
struct Writer {
    bytes: Vec<u8>,
    range: u32,
    bottom: u32,
    missing: u32,
}

impl Writer {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            range: 255,
            bottom: 0,
            missing: 24,
        }
    }

    fn carry(&mut self) {
        for byte in self.bytes.iter_mut().rev() {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                break;
            }
        }
    }

    fn bit(&mut self, chance: u8, is_one: bool) {
        let split = 1 + (((self.range - 1) * u32::from(chance)) >> 8);
        if is_one {
            let (bottom, carries) = self.bottom.overflowing_add(split);
            assert!(!carries);
            self.bottom = bottom;
            self.range -= split;
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.range <<= 1;
            if self.bottom >> 31 == 1 {
                self.carry();
            }
            self.bottom <<= 1;
            self.missing -= 1;
            if self.missing == 0 {
                self.bytes.push((self.bottom >> 24) as u8);
                self.bottom &= 0xFF_FFFF;
                self.missing = 8;
            }
        }
    }

    fn number(&mut self, bits: u32, number: u32) {
        for bit in (0..bits).rev() {
            self.bit(128, number >> bit & 1 == 1);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.number(32, 0);
        self.bytes
    }
}

#[derive(Clone, Copy)]
enum How {
    Mean,
    Down,
    Across,
    Slope,
    /// As the frame before, where that is so many pixels to the right.
    Moved(u32),
}

/// A macroblock: how it is predicted, and whether its brightness is raised or lowered by one step.
type Block = (How, Option<bool>);

/// The greatest quantizer, with which one step of the second order is five levels of brightness.
const COARSE: u32 = 127;
const STEP: u8 = 5;

fn header(is_key: bool, size: [u16; 2], first: &[u8], rest: &[u8]) -> Vec<u8> {
    let tag = u32::from(!is_key) | 1 << 4 | (first.len() as u32) << 5;
    let mut bytes = tag.to_le_bytes()[..3].to_vec();
    if is_key {
        bytes.extend([0x9D, 0x01, 0x2A]);
        bytes.extend(size.iter().flat_map(|side| side.to_le_bytes()));
    }
    bytes.extend(first);
    bytes.extend(rest);
    bytes
}

fn frame(is_key: bool, size: [u16; 2], blocks: &[Block]) -> Vec<u8> {
    let mut bits = Writer::new();
    if is_key {
        bits.number(2, 0);
    }
    bits.number(1, 0); // Segments.
    bits.number(1 + 6 + 3, 0); // The loop filter.
    bits.number(1, 0); // What turns it up or down.
    bits.number(2, 0); // One partition.
    bits.number(7, COARSE);
    bits.number(5, 0);
    if !is_key {
        bits.number(2 + 2 + 2 + 2, 0); // The golden and the alternative frame stay.
    }
    bits.number(1, 1); // The chances last.
    if !is_key {
        bits.number(1, 1); // The frame becomes the last one.
    }
    for chance in tables::COEFFICIENT_UPDATES
        .as_flattened()
        .as_flattened()
        .as_flattened()
    {
        bits.bit(*chance, false);
    }
    bits.number(1, 1);
    bits.number(8, 128);
    if !is_key {
        bits.number(24, 0x80_80_80);
        bits.number(2, 0);
        for chance in tables::VECTOR_UPDATES.as_flattened() {
            bits.bit(*chance, false);
        }
    }
    let mut packed = Writer::new();
    let mut before: Option<Block> = None;
    for &(how, change) in blocks {
        bits.bit(128, change.is_none());
        write_modes(&mut bits, is_key, how, before.map(|(how, _)| how));
        if let Some(is_less) = change {
            assert!(
                !matches!(before, Some((_, Some(_)))),
                "traces are not kept here"
            );
            write_step(&mut packed, is_less);
        }
        before = Some((how, change));
    }
    header(is_key, size, &bits.finish(), &packed.finish())
}

fn write_modes(bits: &mut Writer, is_key: bool, how: How, before: Option<How>) {
    let whole: &[(u8, bool)] = match (is_key, how) {
        (true, How::Mean) => &[(145, true), (156, false), (163, false)],
        (true, How::Down) => &[(145, true), (156, false), (163, true)],
        (true, How::Across) => &[(145, true), (156, true), (128, false)],
        (true, How::Slope) => &[(145, true), (156, true), (128, true)],
        (false, How::Mean) => &[(128, false), (112, false)],
        (_, How::Moved(_)) => &[(128, true), (128, false)],
        (false, _) => unimplemented!("a way that no test needs"),
    };
    for (chance, is_one) in whole {
        bits.bit(*chance, *is_one);
    }
    let How::Moved(pixels) = how else {
        let colours = if is_key {
            [142, 114, 183]
        } else {
            [162, 101, 204]
        };
        let ones = match how {
            How::Mean => 0,
            How::Down => 1,
            How::Across => 2,
            _ => 3,
        };
        for (index, chance) in colours.into_iter().enumerate() {
            if index > ones {
                break;
            }
            bits.bit(chance, index < ones);
        }
        return;
    };
    // One neighbour that moved speaks twice for its own motion.
    let votes = match before {
        Some(How::Moved(0)) => [2, 0],
        Some(How::Moved(_)) => [0, 2],
        _ => [0, 0],
    };
    if pixels == 0 {
        bits.bit(tables::MOTION_MODES[votes[0]][0], false);
        return;
    }
    assert_eq!(votes, [0, 0], "only the first macroblock moves");
    for kind in 0..3 {
        bits.bit(tables::MOTION_MODES[0][kind], true);
    }
    bits.bit(tables::MOTION_MODES[0][3], false);
    let [down, across] = tables::VECTORS;
    bits.bit(down[0], false);
    for chance in [2, 3, 4] {
        bits.bit(down[chance], false);
    }
    // Quarters of a pixel, of which more than eight are told by ten bits.
    let quarters = pixels * 4;
    assert!(quarters > 15);
    bits.bit(across[0], true);
    for bit in [0, 1, 2, 9, 8, 7, 6, 5, 4, 3] {
        bits.bit(across[9 + bit], quarters >> bit & 1 == 1);
    }
    bits.bit(across[1], false);
}

/// One step of the first coefficient of the second order, and nothing in any other block.
fn write_step(packed: &mut Writer, is_less: bool) {
    let second = &tables::COEFFICIENTS[1];
    for (chance, is_one) in [
        (second[0][0][0], true),
        (second[0][0][1], true),
        (second[0][0][2], false),
    ] {
        packed.bit(chance, is_one);
    }
    packed.bit(128, is_less);
    packed.bit(second[1][1][0], false);
    for _ in 0..16 {
        packed.bit(tables::COEFFICIENTS[0][1][0][0], false);
    }
    for _ in 0..8 {
        packed.bit(tables::COEFFICIENTS[2][0][0][0], false);
    }
}

/// The brightness of the first pixel of each macroblock, when all of its pixels have the same.
fn levels(decoder: &Decoder) -> Vec<u8> {
    let shown = decoder.shown().expect("a frame is shown");
    let [width, height] = shown.size;
    let yuv = shown.yuv();
    let mut levels = Vec::new();
    for top in (0..height).step_by(16) {
        for left in (0..width).step_by(16) {
            let level = yuv[top * width + left];
            for y in top..top + 16 {
                assert_eq!(yuv[y * width + left..][..16], [level; 16]);
            }
            levels.push(level);
        }
    }
    levels
}

fn decoded(frames: &[Vec<u8>]) -> Decoder {
    let mut decoder = Decoder::default();
    for frame in frames {
        decoder.decode(frame).expect("a sound frame");
    }
    decoder
}

const BRIGHT_AND_DARK: [Block; 2] = [(How::Mean, Some(false)), (How::Down, None)];

#[test]
fn a_frame_that_nothing_is_added_to_goes_on_from_its_border() {
    let blocks = [How::Mean, How::Down, How::Across, How::Slope].map(|how| (how, None));
    let decoder = decoded(&[frame(true, [32, 32], &blocks)]);
    // The slope goes on as 127 above and 129 on the left differ from 128 between them.
    assert_eq!(levels(&decoder), [128, 127, 129, 128]);
}

#[test]
fn a_step_of_the_second_order_changes_a_whole_macroblock() {
    let lighter = decoded(&[frame(true, [16, 16], &[(How::Mean, Some(false))])]);
    let darker = decoded(&[frame(true, [16, 16], &[(How::Mean, Some(true))])]);
    assert_eq!(levels(&lighter), [128 + STEP]);
    assert_eq!(levels(&darker), [128 - STEP]);
}

#[test]
fn a_moved_macroblock_shows_what_was_beside_it() {
    let first = frame(true, [32, 16], &BRIGHT_AND_DARK);
    let moved = [(How::Moved(16), None), (How::Moved(0), Some(false))];
    let decoder = decoded(&[first, frame(false, [32, 16], &moved)]);
    assert_eq!(levels(&decoder), [127, 127 + STEP]);
}

#[test]
fn a_film_has_the_tones_it_has_in_the_game() {
    // Grey of these levels, once taken out of the limited range, and what the game showed for it.
    let filmed = [
        (15, 7),
        (31, 25),
        (47, 42),
        (63, 60),
        (80, 80),
        (128, 129),
        (192, 194),
    ];
    for (level, expected) in filmed {
        let mut picture = Frame::new([2, 2]);
        let [luma, colours @ ..] = &mut picture.planes;
        luma.pixels.fill((level * 219_u32).div_ceil(255) as u8 + 16);
        for plane in colours {
            plane.pixels.fill(128);
        }
        let shown = picture.rgba();
        assert_eq!(shown.len(), 2 * 2 * 4);
        let [red, green, blue, alpha] = shown[..4] else {
            unreachable!("a pixel has four bytes")
        };
        assert!(red == green && green == blue && alpha == 255);
        assert!(
            red.abs_diff(expected) <= 2,
            "{level} is shown as {red}, not {expected}"
        );
    }
}

#[test]
fn a_frame_says_what_is_wrong_with_it() {
    let whole = frame(true, [16, 16], &[(How::Mean, None)]);
    let error = |bytes: &[u8]| {
        Decoder::default()
            .decode(bytes)
            .expect_err("a broken frame")
    };
    let mut unmarked = whole.clone();
    unmarked[3] = 0;
    let mut large = whole.clone();
    large[6..8].copy_from_slice(&(MAX_SIDE as u16 + 1).to_le_bytes());
    let mut empty = whole.clone();
    empty[6..8].fill(0);
    let later = frame(false, [16, 16], &[(How::Moved(0), None)]);
    let errors = [&whole[..2], &whole[..12], &unmarked, &large, &empty, &later].map(error);
    let texts = errors.map(|error| error.to_string());
    let expected = [
        "the VP8 frame has no header",
        "the VP8 frame has a first partition that is cut",
        "the VP8 frame has no start code",
        "the film exceeds the limit of pixels",
        "the VP8 frame has no size",
        "the VP8 frame has no frame before it",
    ];
    assert_eq!(texts, expected);
}

#[test]
fn a_frame_of_another_size_does_not_replace_the_film() {
    let mut decoder = decoded(&[frame(true, [16, 16], &[(How::Mean, None)])]);
    let wider = frame(true, [32, 16], &BRIGHT_AND_DARK);
    let error = Error::Frame("another size than those before it");
    assert_eq!(decoder.decode(&wider), Err(error));
    assert_eq!(levels(&decoder), [128]);
}

#[test]
fn no_change_of_a_byte_makes_the_decoder_panic() {
    let frames = [
        frame(true, [32, 16], &BRIGHT_AND_DARK),
        frame(
            false,
            [32, 16],
            &[(How::Moved(16), None), (How::Moved(0), None)],
        ),
    ];
    let mut decoded = 0;
    for broken in 0..2 {
        for at in 0..frames[broken].len() {
            for change in [1, 0x10, 0x55, 0x80, 0xFF] {
                let mut frames = frames.clone();
                frames[broken][at] ^= change;
                let mut decoder = Decoder::default();
                decoded += frames
                    .iter()
                    .filter(|frame| decoder.decode(frame).is_ok())
                    .count();
            }
        }
    }
    assert!(decoded > 0, "some of them are still frames");
}

#[test]
fn noise_after_a_sound_header_does_not_make_the_decoder_panic() {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut noise = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as u8
    };
    for _ in 0..200 {
        let mut decoder = Decoder::default();
        for is_key in [true, false, false, false] {
            let [first, rest] =
                [600, 900].map(|length| (0..length).map(|_| noise()).collect::<Vec<_>>());
            let mut bytes = header(is_key, [48, 48], &first, &rest);
            // Eight bits of the first partition: no segments and one partition keep it going.
            let packed = bytes.len() - first.len() - rest.len();
            bytes[packed] &= 0x1F;
            let result = decoder.decode(&bytes);
            assert!(matches!(result, Ok(_) | Err(Error::Frame(_))), "{result:?}");
        }
    }
}

fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
    let mut bytes = id.to_vec();
    bytes.extend((0x1000_0000 | body.len() as u32).to_be_bytes());
    bytes.extend(body);
    bytes
}

fn film(codec: &[u8], flags: u8, frames: &[(i16, Vec<u8>)]) -> Vec<u8> {
    let track = element(&[0xAE], &element(&[0x86], codec));
    let mut cluster = element(&[0xE7], &[0]);
    for (time, frame) in frames {
        let mut block = vec![0x81];
        block.extend(time.to_be_bytes());
        block.push(flags);
        block.extend(frame);
        cluster.extend(element(&[0xA3], &block));
    }
    let info = element(&[0x44, 0x89], &120_f32.to_be_bytes());
    let body = [
        element(&[0x15, 0x49, 0xA9, 0x66], &info),
        element(&[0x16, 0x54, 0xAE, 0x6B], &track),
        element(&[0x1F, 0x43, 0xB6, 0x75], &cluster),
    ];
    element(&[0x18, 0x53, 0x80, 0x67], &body.concat())
}

fn three_pictures() -> Vec<(i16, Vec<u8>)> {
    let same = [(How::Moved(0), Some(false))];
    vec![
        (0, frame(true, [16, 16], &[(How::Mean, None)])),
        (40, frame(false, [16, 16], &same)),
        (80, frame(false, [16, 16], &same)),
    ]
}

#[test]
fn a_film_shows_each_picture_at_its_time_and_goes_round() {
    let film = Film::read(film(b"V_VP8", 0, &three_pictures()).into()).expect("a sound film");
    let mut player = Player::new(Arc::new(film));
    let mut seen = Vec::new();
    for millis in [0, 39, 40, 119, 120, 170, 165] {
        let shown = player.show(millis * 1000).expect("a sound film");
        seen.push(shown.map(|frame| frame.yuv()[0]));
    }
    let [first, second, third] = [128, 128 + STEP, 128 + 2 * STEP].map(Some);
    assert_eq!(seen, [first, None, second, third, first, second, None]);
}

/// A frame that others are predicted from, but that nobody is meant to see.
fn hidden(mut frame: Vec<u8>) -> Vec<u8> {
    frame[0] &= !(1 << 4);
    frame
}

#[test]
fn a_film_shows_nothing_before_the_first_frame_that_is_meant_to_be_seen() {
    let mut pictures = three_pictures();
    pictures[0].1 = hidden(pictures[0].1.clone());
    let film = Film::read(film(b"V_VP8", 0, &pictures).into()).expect("a sound film");
    let mut player = Player::new(Arc::new(film));
    let mut seen = Vec::new();
    for millis in [0, 20, 40, 80, 120, 160] {
        let shown = player.show(millis * 1000).expect("a sound film");
        seen.push(shown.map(|frame| frame.yuv()[0]));
    }
    let [second, third] = [128 + STEP, 128 + 2 * STEP].map(Some);
    assert_eq!(seen, [None, None, second, third, None, second]);
}

#[test]
fn a_hidden_frame_among_others_changes_nothing_on_show() {
    let mut pictures = three_pictures();
    pictures[1].1 = hidden(pictures[1].1.clone());
    let film = Film::read(film(b"V_VP8", 0, &pictures).into()).expect("a sound film");
    let mut player = Player::new(Arc::new(film));
    let shown = [0, 40, 80].map(|millis| {
        let shown = player.show(millis * 1000).expect("a sound film");
        shown.map(|frame| frame.yuv()[0])
    });
    assert_eq!(shown, [Some(128), None, Some(128 + 2 * STEP)]);
}

/// A film of so many frames, one a millisecond.
fn long_film(frames: usize) -> Vec<u8> {
    let first = (0, frame(true, [16, 16], &[(How::Mean, None)]));
    let same = frame(false, [16, 16], &[(How::Moved(0), None)]);
    let rest = (1..frames).map(|at| (at as i16, same.clone()));
    let frames: Vec<_> = std::iter::once(first).chain(rest).collect();
    film(b"V_VP8", 0, &frames)
}

#[test]
fn a_film_far_behind_catches_up_by_so_many_frames_at_a_time() {
    let film = Film::read(long_film(20).into()).expect("a sound film");
    let mut player = Player::new(Arc::new(film));
    let decoded = [(); 4].map(|()| {
        player.show(19_000).expect("a sound film");
        player.decoded_count()
    });
    assert_eq!(decoded, [MAX_STEPS, 2 * MAX_STEPS, 20, 20]);
}

#[test]
fn a_film_has_no_more_frames_than_the_limit() {
    let film = Film::read(long_film(MAX_FRAMES).into()).expect("a sound film");
    assert_eq!(film.len(), MAX_FRAMES);
    let error = Film::read(long_film(MAX_FRAMES + 1).into()).expect_err("too long");
    assert_eq!(error.to_string(), "the film exceeds the limit of frames");
}

#[test]
fn elements_nested_deeper_than_the_limit_are_no_film() {
    let nested = |depth: usize| {
        let segment = [0x18, 0x53, 0x80, 0x67];
        let bytes = (0..depth).fold(Vec::new(), |inner, _| element(&segment, &inner));
        let error = Film::read(bytes.into()).expect_err("no film in it");
        error.to_string()
    };
    assert_eq!(nested(8), "the WebM file has not exactly one track");
    assert_eq!(nested(9), "the film exceeds the limit of nested elements");
    assert_eq!(
        nested(5000),
        "the film exceeds the limit of nested elements"
    );
}

#[test]
fn a_number_that_is_cut_or_too_long_is_told() {
    let read = |bytes: &[u8]| Film::read(bytes.into()).expect_err("no film").to_string();
    let cluster_time = |bytes: &[u8]| {
        let cluster = element(&[0x1F, 0x43, 0xB6, 0x75], &element(&[0xE7], bytes));
        read(&element(&[0x18, 0x53, 0x80, 0x67], &cluster))
    };
    let errors = [
        read(&[0x18, 0x53, 0x80]),
        read(&[0x18, 0x53, 0x80, 0x67]),
        read(&[0x18, 0x53, 0x80, 0x67, 0x10, 0, 0]),
        read(&[0; 16]),
        read(&[0xE7, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFE]),
        cluster_time(&[0; 9]),
    ];
    let expected = [
        "the WebM file ends within a number",
        "the WebM file ends within a number",
        "the WebM file ends within a number",
        "the WebM file has a number of more than eight bytes",
        "the WebM file ends within an element",
        "the WebM file has an integer of more than eight bytes",
    ];
    assert_eq!(errors, expected);
}

/// Motion by whole pixels takes a way of its own, which must end where the other one does.
#[test]
fn motion_past_the_edge_repeats_the_pixels_of_the_edge() {
    let first = frame(true, [32, 16], &BRIGHT_AND_DARK);
    let moved = [(How::Moved(24), None), (How::Moved(0), None)];
    let decoder = decoded(&[first, frame(false, [32, 16], &moved)]);
    assert_eq!(levels(&decoder), [127, 127]);
}

#[test]
fn a_file_that_is_no_film_says_why() {
    let read = |bytes: Vec<u8>| Film::read(bytes.into()).expect_err("no film").to_string();
    let sound = film(b"V_VP8", 0, &three_pictures());
    let errors = [
        read(film(b"V_VP9", 0, &three_pictures())),
        read(film(b"V_VP8", 0b110, &three_pictures())),
        read(film(b"V_VP8", 0, &[])),
        read(sound[..sound.len() - 1].to_vec()),
        read(Vec::new()),
    ];
    let expected = [
        "the WebM file has a track that is not VP8",
        "the WebM file has several frames in one block",
        "the WebM file has no frames",
        "the WebM file ends within an element",
        "the WebM file has not exactly one track",
    ];
    assert_eq!(errors, expected);
}
