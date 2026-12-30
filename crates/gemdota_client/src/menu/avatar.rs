//! The pictures of players: what a service takes for one, and how the menu draws them.
use gemdota_coordinator::{AvatarData, AvatarVersion, PlayerId};
use gemdota_draw::{FilmPicture, ResidencyKey};
use gemdota_ui::{Image, menu::MAX_PROFILES};
use miniz_oxide::{
    DataFormat, MZFlush, MZStatus,
    inflate::stream::{InflateState, inflate},
};
use std::{collections::BTreeMap, fmt, sync::Arc};

/// How many pixels an avatar is wide and high.
pub const AVATAR_SIDE: usize = gemdota_coordinator::AVATAR_SIDE as usize;
/// The longest file that a service takes.
pub const MAX_AVATAR_BYTES: usize = gemdota_coordinator::MAX_AVATAR_BYTES;
/// The longest file that a player can choose. What is not of the picture in it is left out.
pub const MAX_PICTURE_BYTES: usize = 4 << 20;
/// Decoded 8-bit RGBA byte length of one `AVATAR_SIDE` squared avatar (`262,144` bytes).
pub const MAX_AVATAR_DECODED_RGBA_BYTES: usize = AVATAR_SIDE * AVATAR_SIDE * 4;
/// Maximum uncompressed scanline byte length for an 8-bit RGBA avatar (`262,400` bytes).
pub const MAX_AVATAR_SCANLINE_BYTES: usize = AVATAR_SIDE * (1 + AVATAR_SIDE * 4);
/// Maximum number of decoded or negatively cached remote avatars kept in memory across services.
pub const MAX_CACHED_AVATARS: usize = 64;
/// Maximum distinct accounts requested in a single coordinator avatar batch.
pub const MAX_AVATAR_BATCH: usize = 16;

/// The name under which the menu finds [`AvatarSheet`].
pub(crate) const SHEET: &str = "avatars";
/// Side length in pixels of the square dynamic avatar sheet (`512 × 512`, matching `gemdota_video::MAX_SIDE`).
const SHEET_SIDE: usize = 512;
/// Side length in pixels of high-resolution cells for Profile, Form, Own Dock, and Player Card displays.
const LARGE_CELL: usize = 128;
/// Side length in pixels of compact cells for visible Ladder rows and pinned own-rank rows.
const SMALL_CELL: usize = 64;
/// Number of high-resolution (`128 × 128`) cells across one row of [`SHEET`].
const LARGE_COLUMNS: usize = SHEET_SIDE / LARGE_CELL;
/// Number of compact (`64 × 64`) cells across one row of [`SHEET`].
const SMALL_COLUMNS: usize = SHEET_SIDE / SMALL_CELL;
/// Number of compact (`64 × 64`) cells packed into the right-hand quadrant beside the third high-res row.
const QUADRANT_SMALL_CELLS: usize = 4;
/// Sheet cell reserved for the active profile form preview (cells `0..MAX_PROFILES` are local profiles).
pub(super) const FORM_CELL: usize = MAX_PROFILES;
/// Sheet cell reserved for the signed-in player's synced remote avatar (Profile header, dock, active row).
pub(super) const OWN_REMOTE_CELL: usize = FORM_CELL + 1;
/// Sheet cell reserved for the inspected public player profile card modal.
pub(super) const CARD_CELL: usize = OWN_REMOTE_CELL + 1;
/// Number of high-resolution (`128 × 128`) cells in [`SHEET`] (`8` local profiles + Form + Own + Card).
const LARGE_CELLS: usize = CARD_CELL + 1;
/// Compact (`64 × 64`) sheet cell reserved for the pinned "Your rank" row on the Ladder page.
pub(super) const LADDER_OWN_CELL: usize = LARGE_CELLS;
/// First compact (`64 × 64`) sheet cell reserved for currently visible Ladder rows.
pub(super) const LADDER_CELL_BASE: usize = LADDER_OWN_CELL + 1;
/// Total compact (`64 × 64`) cells in the remaining quadrant (`4`) plus bottom `512 × 128` strip (`16`).
const SMALL_CELLS: usize = QUADRANT_SMALL_CELLS + SMALL_COLUMNS * 2;
/// How many avatars can be on the screen simultaneously (`11` high-res + `20` compact = `31` cells).
pub(super) const CELLS: usize = LARGE_CELLS + SMALL_CELLS;
/// Maximum visible Ladder rows packed into [`SHEET`] simultaneously (`19` compact cells).
pub(super) const MAX_VISIBLE_LADDER_AVATARS: usize = CELLS - LADDER_CELL_BASE;

const _: () = assert!(LADDER_CELL_BASE < CELLS);
const _: () = assert!(MAX_VISIBLE_LADDER_AVATARS >= 16);
const _: () = assert!(SHEET_SIDE <= gemdota_video::MAX_SIDE);
const _: () = assert!(AVATAR_SIDE == LARGE_CELL * 2);
const _: () = assert!(AVATAR_SIDE == SMALL_CELL * 4);
const _: () = assert!(LARGE_CELLS == 11);
const _: () = assert!(65_536 % SHEET_SIDE == 0);

/// A still PNG of [`AVATAR_SIDE`] squared pixels in no more than [`MAX_AVATAR_BYTES`], with nothing in it but the
/// picture: no text, no profile and no place where it was taken.
#[derive(Clone, PartialEq, Eq)]
pub struct Avatar {
    png: Arc<[u8]>,
    rgba: Arc<[u8]>,
    key: ResidencyKey,
}

impl fmt::Debug for Avatar {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Avatar({} bytes)", self.png.len())
    }
}

impl Avatar {
    fn from_parts(png: Arc<[u8]>, rgba: Arc<[u8]>) -> Self {
        let key = ResidencyKey::from_tagged(b"avatar", &rgba);
        Self { png, rgba, key }
    }

    /// Makes an avatar of a local file chosen by the player, stripping ancillary metadata chunks
    /// and trailing bytes after `IEND` before enforcing [`MAX_AVATAR_BYTES`].
    #[must_use]
    pub fn from_picture(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() || bytes.len() > MAX_PICTURE_BYTES {
            return None;
        }
        let mut parts = parse_parts(bytes, false)?;
        let header = parts.first().filter(|p| p.kind == *b"IHDR")?;
        let colour = *header.data.get(9)?;
        if colour != 3 {
            parts.retain(|part| part.kind != *b"PLTE");
        }
        let whole = parts.iter().map(|part| part.whole);
        let png = [&SIGNATURE[..]]
            .into_iter()
            .chain(whole)
            .collect::<Vec<_>>()
            .concat();
        if png.len() > MAX_AVATAR_BYTES {
            return None;
        }
        Some(Self::from_parts(png.into(), decode(&parts)?.into()))
    }

    /// Defensively decodes untrusted remote avatar bytes received from a coordinator service.
    ///
    /// Enforces `1..=MAX_AVATAR_BYTES`, strict chunk allowlist (`IHDR`, indexed-only `PLTE`,
    /// `tRNS`, `IDAT`, `IEND`), zero trailing bytes after `IEND`, exact `256×256` 8-bit non-interlaced
    /// dimensions, and hard scanline decompression caps (`<= MAX_AVATAR_SCANLINE_BYTES`).
    #[must_use]
    pub fn from_wire(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
            return None;
        }
        let parts = parse_parts(bytes, true)?;
        let rgba = decode(&parts)?;
        Some(Self::from_parts(Arc::from(bytes), rgba.into()))
    }

    /// The file, as services take it.
    #[must_use]
    pub fn png(&self) -> &[u8] {
        &self.png
    }

    /// Content-addressed key for dirty-checking individual cells inside [`AvatarSheet`].
    pub(super) fn key(&self) -> ResidencyKey {
        self.key
    }

    /// Decoded `256×256` 8-bit RGBA pixels (`MAX_AVATAR_DECODED_RGBA_BYTES`).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn rgba(&self) -> &[u8] {
        &self.rgba
    }
}

/// Service identity scoping cached remote avatars so different services never share entries.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ServiceKey {
    kind: &'static str,
    address: String,
}

impl ServiceKey {
    #[must_use]
    pub fn new(kind: &'static str, address: &str) -> Self {
        Self {
            kind,
            address: address.to_owned(),
        }
    }
}

struct CacheEntry {
    version: AvatarVersion,
    /// `None` records a negative-cached decode failure so hostile payloads are never re-decoded.
    avatar: Option<Avatar>,
    last_used: u64,
}

/// Bounded LRU cache of remote peer avatars scoped by `(ServiceKey, PlayerId)`.
#[derive(Default)]
pub(super) struct AvatarCache {
    entries: BTreeMap<(ServiceKey, PlayerId), CacheEntry>,
    clock: u64,
    #[cfg(test)]
    decode_attempts: usize,
}

impl AvatarCache {
    fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    #[must_use]
    pub fn version(&self, service: &ServiceKey, player: PlayerId) -> Option<AvatarVersion> {
        self.entries
            .get(&(service.clone(), player))
            .map(|entry| entry.version)
    }

    #[must_use]
    pub fn get(&self, service: &ServiceKey, player: PlayerId) -> Option<&Avatar> {
        self.entries
            .get(&(service.clone(), player))
            .and_then(|entry| entry.avatar.as_ref())
    }

    pub fn touch(&mut self, service: &ServiceKey, player: PlayerId) {
        let now = self.tick();
        if let Some(entry) = self.entries.get_mut(&(service.clone(), player)) {
            entry.last_used = now;
        }
    }

    /// Inserts or updates a remote wire avatar, skipping decode when the cached version already
    /// matches and negatively caching decode failures to avoid re-decoding hostile bytes.
    ///
    /// Returns `(changed, evicted)` where `evicted` lists any LRU entries removed to stay within
    /// [`MAX_CACHED_AVATARS`].
    pub fn insert_wire(
        &mut self,
        service: ServiceKey,
        player: PlayerId,
        data: &AvatarData,
    ) -> (bool, Vec<(ServiceKey, PlayerId)>) {
        let key = (service, player);
        let now = self.tick();
        if let Some(existing) = self.entries.get_mut(&key)
            && existing.version == data.version
        {
            existing.last_used = now;
            return (false, Vec::new());
        }
        #[cfg(test)]
        {
            self.decode_attempts += 1;
        }
        let decoded = Avatar::from_wire(data.bytes.as_bytes());
        let had_avatar = self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.avatar.is_some());
        let has_avatar = decoded.is_some();
        self.entries.insert(
            key,
            CacheEntry {
                version: data.version,
                avatar: decoded,
                last_used: now,
            },
        );
        let evicted = self.evict_excess();
        (had_avatar || has_avatar, evicted)
    }

    /// Removes any cached avatar for `(service, player)` when cleared remotely or invalidated.
    pub fn remove(&mut self, service: &ServiceKey, player: PlayerId) -> bool {
        self.entries.remove(&(service.clone(), player)).is_some()
    }

    fn evict_excess(&mut self) -> Vec<(ServiceKey, PlayerId)> {
        let mut evicted = Vec::new();
        while self.entries.len() > MAX_CACHED_AVATARS {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else {
                break;
            };
            self.entries.remove(&oldest);
            evicted.push(oldest);
        }
        evicted
    }

    #[cfg(test)]
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    #[must_use]
    pub fn decode_attempts(&self) -> usize {
        self.decode_attempts
    }
}

/// Exact 8-byte PNG file signature (ISO/IEC 15948).
const SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

/// A chunk of a PNG.
#[derive(Clone, Copy)]
struct Part<'a> {
    kind: [u8; 4],
    data: &'a [u8],
    /// With its length, kind and checksum.
    whole: &'a [u8],
}

/// Parses PNG chunks and verifies CRC32 checksums.
///
/// When `strict_wire` is `true`, rejects every ancillary/metadata chunk and any trailing bytes
/// after `IEND`. When `false` (local user files), strips ancillary chunks and trailing bytes.
fn parse_parts(bytes: &[u8], strict_wire: bool) -> Option<Vec<Part<'_>>> {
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
            // Services take no such part without data, and none with data at the end.
            b"PLTE" | b"tRNS" if data.is_empty() => return None,
            b"IEND" if !data.is_empty() => return None,
            b"IHDR" | b"PLTE" | b"tRNS" | b"IDAT" | b"IEND" => {
                parts.push(Part { kind, data, whole })
            }
            // Animation chunks are never accepted even in local files.
            b"acTL" => return None,
            // Ancillary chunks are stripped for local files but strictly rejected on the wire.
            [first, ..] if !strict_wire && first.is_ascii_lowercase() => {}
            _ => return None,
        }
        rest = &rest[whole.len()..];
        if kind == *b"IEND" {
            if strict_wire && !rest.is_empty() {
                return None;
            }
            return Some(parts);
        }
    }
}

/// The checksum of a part, whose polynomial is x^32 and the sum of these powers of x.
fn crc32(bytes: &[u8]) -> u32 {
    /// Exponents of the standard IEEE 802.3 / PNG CRC-32 generator polynomial.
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
    let (end, pixels) = rest.split_last()?;
    if end.kind != *b"IEND" || pixels.is_empty() || pixels.iter().any(|part| part.kind != *b"IDAT")
    {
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
            palette.is_empty(),
            matches!(clear, [] | [0, _, 0, _, 0, _]),
        ),
        3 => (1, has_palette, clear.len() <= colours.len()),
        4 => (2, palette.is_empty(), clear.is_empty()),
        6 => (4, palette.is_empty(), clear.is_empty()),
        _ => return None,
    };
    if !is_palette_right || !is_clear_right {
        return None;
    }
    let scanline_bytes = AVATAR_SIDE * (1 + AVATAR_SIDE * channels);
    if scanline_bytes > MAX_AVATAR_SCANLINE_BYTES {
        return None;
    }
    let packed: Vec<u8> = pixels.iter().flat_map(|part| part.data).copied().collect();
    let samples = unfilter(&unpack(&packed, scanline_bytes)?, channels)?;
    let seen = |is_clear: bool| if is_clear { 0 } else { 255 };
    let mut rgba = Vec::with_capacity(MAX_AVATAR_DECODED_RGBA_BYTES);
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
    (rgba.len() == MAX_AVATAR_DECODED_RGBA_BYTES).then_some(rgba)
}

/// What is packed, if it is one stream that has this length exactly.
fn unpack(packed: &[u8], length: usize) -> Option<Vec<u8>> {
    if length > MAX_AVATAR_SCANLINE_BYTES {
        return None;
    }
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

/// Pixel `(x, y, side)` rectangle of `cell` inside the `512 × 512` two-tier avatar sheet.
const fn cell_rect(cell: usize) -> Option<(usize, usize, usize)> {
    if cell < LARGE_CELLS {
        let x = (cell % LARGE_COLUMNS) * LARGE_CELL;
        let y = (cell / LARGE_COLUMNS) * LARGE_CELL;
        return Some((x, y, LARGE_CELL));
    }
    if cell < CELLS {
        let small = cell - LARGE_CELLS;
        if small < QUADRANT_SMALL_CELLS {
            let x = (LARGE_COLUMNS - 1) * LARGE_CELL + (small % 2) * SMALL_CELL;
            let y = 2 * LARGE_CELL + (small / 2) * SMALL_CELL;
            return Some((x, y, SMALL_CELL));
        }
        let strip = small - QUADRANT_SMALL_CELLS;
        let x = (strip % SMALL_COLUMNS) * SMALL_CELL;
        let y = 3 * LARGE_CELL + (strip / SMALL_COLUMNS) * SMALL_CELL;
        return Some((x, y, SMALL_CELL));
    }
    None
}

fn blit_cell(pixels: &mut [u8], cx: usize, cy: usize, side: usize, rgba: &[u8]) {
    for y in 0..side {
        let row_offset = (cy + y) * SHEET_SIDE + cx;
        for x in 0..side {
            let target = (row_offset + x) * 4;
            let mean = if side == LARGE_CELL {
                four_to_one(rgba, [2 * x, 2 * y])
            } else {
                sixteen_to_one(rgba, [4 * x, 4 * y])
            };
            pixels[target..target + 4].copy_from_slice(&mean);
        }
    }
}

fn clear_cell(pixels: &mut [u8], cx: usize, cy: usize, side: usize) {
    for y in 0..side {
        let start = ((cy + y) * SHEET_SIDE + cx) * 4;
        pixels[start..start + side * 4].fill(0);
    }
}

fn sheet_residency_key(slots: &[Option<ResidencyKey>; CELLS]) -> ResidencyKey {
    let mut encoded = [0u8; CELLS * 33];
    for (idx, slot) in slots.iter().enumerate() {
        let base = idx * 33;
        if let Some(key) = slot {
            encoded[base] = 1;
            encoded[base + 1..base + 33].copy_from_slice(key.as_bytes());
        }
    }
    ResidencyKey::from_tagged(SHEET.as_bytes(), &encoded)
}

/// Dirty-tracked `512 × 512` avatar sheet compositor that rebuilds only changed cells when an
/// avatar or slot assignment actually changes (never on unrelated dashboard revisions).
pub(super) struct AvatarSheet {
    slots: [Option<ResidencyKey>; CELLS],
    pixels: Vec<u8>,
    picture: Option<FilmPicture>,
    #[cfg(test)]
    rebuilds: usize,
}

impl Default for AvatarSheet {
    fn default() -> Self {
        Self {
            slots: [None; CELLS],
            pixels: Vec::new(),
            picture: None,
            #[cfg(test)]
            rebuilds: 0,
        }
    }
}

impl AvatarSheet {
    /// Synchronizes the dynamic avatar sheet with `avatars`, returning a cached [`FilmPicture`]
    /// without work when every slot matches the previous frame.
    pub(super) fn sync<'a>(
        &mut self,
        avatars: impl IntoIterator<Item = (usize, &'a Avatar)>,
    ) -> Option<FilmPicture> {
        let mut next_keys = [None; CELLS];
        let mut next_refs: [Option<&'a Avatar>; CELLS] = [None; CELLS];
        for (cell, avatar) in avatars {
            if cell < CELLS {
                next_keys[cell] = Some(avatar.key());
                next_refs[cell] = Some(avatar);
            }
        }
        if next_keys == self.slots {
            return self.picture.clone();
        }
        if next_keys.iter().all(Option::is_none) {
            self.slots = next_keys;
            self.pixels.clear();
            self.picture = None;
            return None;
        }
        let byte_len = SHEET_SIDE * SHEET_SIDE * 4;
        if self.pixels.len() != byte_len {
            self.pixels.resize(byte_len, 0);
        }
        for cell in 0..CELLS {
            if next_keys[cell] == self.slots[cell] {
                continue;
            }
            let Some((cx, cy, side)) = cell_rect(cell) else {
                continue;
            };
            match next_refs[cell] {
                Some(avatar) => blit_cell(&mut self.pixels, cx, cy, side, &avatar.rgba),
                None => clear_cell(&mut self.pixels, cx, cy, side),
            }
        }
        self.slots = next_keys;
        let key = sheet_residency_key(&self.slots);
        let picture = FilmPicture {
            size: [SHEET_SIDE as u32; 2],
            key,
            pixels: self.pixels.clone().into(),
        };
        self.picture = Some(picture.clone());
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
        Some(picture)
    }

    #[cfg(test)]
    #[must_use]
    pub(super) fn rebuilds(&self) -> usize {
        self.rebuilds
    }
}

/// Alpha-weighted mean of a `4 × 4` block of pixels by averaging its four `2 × 2` sub-blocks.
fn sixteen_to_one(rgba: &[u8], [x, y]: [usize; 2]) -> [u8; 4] {
    let four = [[0, 0], [2, 0], [0, 2], [2, 2]]
        .map(|[dx, dy]| four_to_one(rgba, [x + dx, y + dy]).map(u32::from));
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
    let (x, y, side) = cell_rect(cell)?;
    let unit = 65_536 / SHEET_SIDE;
    let uv = [
        (x * unit) as u32,
        (y * unit) as u32,
        ((x + side) * unit) as u32,
        ((y + side) * unit) as u32,
    ];
    Image::live(SHEET, [side as u16; 2], uv)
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
            let mut parts = parse_parts(&whole, false).expect("parts");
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
        let solid = |value: u8| {
            Avatar::from_parts(
                Arc::from([]),
                vec![value; 4 * AVATAR_SIDE * AVATAR_SIDE].into(),
            )
        };
        // Every cell is disjoint and strictly within the 512x512 sheet.
        for a in 0..CELLS {
            let (ax, ay, as_) = cell_rect(a).expect("valid cell a");
            assert!(ax + as_ <= SHEET_SIDE && ay + as_ <= SHEET_SIDE);
            for b in (a + 1)..CELLS {
                let (bx, by, bs) = cell_rect(b).expect("valid cell b");
                let disjoint = ax + as_ <= bx || bx + bs <= ax || ay + as_ <= by || by + bs <= ay;
                assert!(disjoint, "cells {a} and {b} overlap");
            }
        }
        assert_eq!(image(CARD_CELL).unwrap().dimensions(), Some([128, 128]));
        assert_eq!(
            image(OWN_REMOTE_CELL).unwrap().dimensions(),
            Some([128, 128])
        );
        assert_eq!(image(FORM_CELL).unwrap().dimensions(), Some([128, 128]));
        assert_eq!(
            image(LADDER_CELL_BASE).unwrap().dimensions(),
            Some([64, 64])
        );

        let avatars = [
            (0, solid(10)),
            (CARD_CELL, solid(20)),
            (CELLS - 1, solid(30)),
        ];
        let mut sheet = AvatarSheet::default();
        let pic = sheet
            .sync(avatars.iter().map(|(cell, avatar)| (*cell, avatar)))
            .expect("sheet picture");
        assert_eq!(sheet.rebuilds(), 1);
        // Repeating the identical cell set skips rebuild completely.
        let pic_again = sheet
            .sync(avatars.iter().map(|(cell, avatar)| (*cell, avatar)))
            .expect("cached sheet picture");
        assert_eq!(sheet.rebuilds(), 1);
        assert_eq!(pic.key, pic_again.key);

        let width = pic.size[0] as usize;
        let value_at = |cell: usize| {
            let (x, y, side) = cell_rect(cell).expect("valid cell");
            pic.pixels[((y + side / 2) * width + (x + side / 2)) * 4]
        };
        let seen: Vec<u8> = (0..CELLS).map(value_at).collect();
        let mut wanted = vec![0; CELLS];
        (wanted[0], wanted[CARD_CELL], wanted[CELLS - 1]) = (10, 20, 30);
        assert_eq!(seen, wanted);
        assert!(image(CELLS - 1).is_some());
        assert!(image(CELLS).is_none());
    }

    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut body = Vec::with_capacity(4 + data.len());
        body.extend_from_slice(kind);
        body.extend_from_slice(data);
        let mut out = Vec::with_capacity(12 + data.len());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
        out
    }

    fn wire_png_with_ihdr_and_idat(
        width: u32,
        height: u32,
        color: u8,
        interlace: u8,
        idat: &[u8],
    ) -> Vec<u8> {
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, color, 0, 0, interlace]);
        let mut out = SIGNATURE.to_vec();
        out.extend(png_chunk(b"IHDR", &ihdr));
        out.extend(png_chunk(b"IDAT", idat));
        out.extend(png_chunk(b"IEND", &[]));
        out
    }

    #[test]
    fn from_wire_accepts_strict_valid_color_types_and_matches_rgba() {
        use png::ColorType;
        for (color, channels) in [
            (ColorType::Grayscale, 1),
            (ColorType::Rgb, 3),
            (ColorType::Indexed, 1),
            (ColorType::GrayscaleAlpha, 2),
            (ColorType::Rgba, 4),
        ] {
            let encoded = file(AVATAR_SIDE, |encoder| {
                encoder.set_color(color);
                if color == ColorType::Indexed {
                    encoder.set_palette(
                        (0..=255)
                            .flat_map(|i| [i, 255 - i, 42])
                            .collect::<Vec<u8>>(),
                    );
                }
                channels
            });
            let decoded = Avatar::from_wire(&encoded).unwrap_or_else(|| panic!("{color:?}"));
            assert_eq!(decoded.rgba().len(), MAX_AVATAR_DECODED_RGBA_BYTES);
            assert_eq!(decoded.rgba(), expected(&encoded).as_slice());
        }
    }

    #[test]
    fn from_wire_rejects_hostile_and_non_conforming_payloads() {
        let valid = plain();
        let mut with_trailing = valid.clone();
        with_trailing.extend_from_slice(b"junk");
        let with_text = file(AVATAR_SIDE, |enc| {
            enc.add_text_chunk("Comment".into(), "smuggled".into())
                .expect("text chunk");
            3
        });
        let with_gamma = file(AVATAR_SIDE, |enc| {
            enc.set_source_gamma(png::ScaledFloat::new(0.45));
            3
        });
        let with_rgb_plte = [
            &valid[..33],
            &png_chunk(b"PLTE", &[10, 20, 30]),
            &valid[33..],
        ]
        .concat();
        let animated = file(AVATAR_SIDE, |enc| {
            enc.set_animated(1, 0).expect("apng");
            3
        });
        let mut bad_crc = valid.clone();
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 0x01;
        let bomb_raw = vec![0u8; MAX_AVATAR_SCANLINE_BYTES + 65_536];
        let bomb_zlib = miniz_oxide::deflate::compress_to_vec_zlib(&bomb_raw, 6);
        let bomb_png =
            wire_png_with_ihdr_and_idat(AVATAR_SIDE as u32, AVATAR_SIDE as u32, 6, 0, &bomb_zlib);
        assert!(bomb_png.len() <= MAX_AVATAR_BYTES);
        let interlaced = wire_png_with_ihdr_and_idat(
            AVATAR_SIDE as u32,
            AVATAR_SIDE as u32,
            6,
            1,
            &miniz_oxide::deflate::compress_to_vec_zlib(&vec![0u8; MAX_AVATAR_SCANLINE_BYTES], 1),
        );
        let non_square = file(128, |_| 3);
        let rect_256x255 = wire_png_with_ihdr_and_idat(256, 255, 2, 0, &[]);
        let large_512 = file(512, |_| 3);
        let too_large = vec![0xaa; MAX_AVATAR_BYTES + 1];
        for (label, payload) in [
            ("empty", &[][..]),
            ("over MAX_AVATAR_BYTES", &too_large[..]),
            ("trailing bytes after IEND", &with_trailing[..]),
            ("ancillary tEXt chunk", &with_text[..]),
            ("ancillary gAMA chunk", &with_gamma[..]),
            ("PLTE on RGB", &with_rgb_plte[..]),
            ("acTL animated PNG", &animated[..]),
            ("bad CRC", &bad_crc[..]),
            ("decompression bomb", &bomb_png[..]),
            ("interlaced PNG", &interlaced[..]),
            ("128x128", &non_square[..]),
            ("256x255", &rect_256x255[..]),
            ("512x512", &large_512[..]),
            ("SVG markup", b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
            ("HTML script", b"<html><script>alert(1)</script></html>"),
            ("JSON payload", b"{\"avatar\":true}"),
        ] {
            assert_eq!(Avatar::from_wire(payload), None, "{label}");
        }
    }

    #[test]
    fn avatar_cache_negative_caches_skips_matching_versions_and_isolates_services() {
        use gemdota_coordinator::AvatarBytes;
        let svc_a = ServiceKey::new("arena", "arena-a.example");
        let svc_b = ServiceKey::new("arena", "arena-b.example");
        let valid = AvatarBytes::new(plain()).expect("valid avatar bytes");
        let hostile = AvatarBytes::new(b"<svg/>".to_vec()).expect("hostile bytes");
        let mut cache = AvatarCache::default();
        let (ver1, ver2, bad_ver) = (
            AvatarVersion([1u8; 32]),
            AvatarVersion([2u8; 32]),
            AvatarVersion([9u8; 32]),
        );

        assert!(
            cache
                .insert_wire(
                    svc_a.clone(),
                    PlayerId(1),
                    &AvatarData {
                        version: ver1,
                        bytes: valid.clone()
                    },
                )
                .0
        );
        assert!(cache.get(&svc_a, PlayerId(1)).is_some());
        assert!(cache.get(&svc_b, PlayerId(1)).is_none());
        assert_eq!(cache.version(&svc_b, PlayerId(1)), None);
        assert_eq!(cache.decode_attempts(), 1);

        // Matching version skips decode; newer version decodes and replaces.
        assert!(
            !cache
                .insert_wire(
                    svc_a.clone(),
                    PlayerId(1),
                    &AvatarData {
                        version: ver1,
                        bytes: valid.clone()
                    },
                )
                .0
        );
        assert_eq!(cache.decode_attempts(), 1);
        assert!(
            cache
                .insert_wire(
                    svc_a.clone(),
                    PlayerId(1),
                    &AvatarData {
                        version: ver2,
                        bytes: valid
                    },
                )
                .0
        );
        assert_eq!(cache.decode_attempts(), 2);
        assert_eq!(cache.version(&svc_a, PlayerId(1)), Some(ver2));

        // Hostile payload is negatively cached and never re-decoded while version stays equal.
        assert!(
            !cache
                .insert_wire(
                    svc_a.clone(),
                    PlayerId(2),
                    &AvatarData {
                        version: bad_ver,
                        bytes: hostile.clone()
                    },
                )
                .0
        );
        assert!(cache.get(&svc_a, PlayerId(2)).is_none());
        assert_eq!(cache.version(&svc_a, PlayerId(2)), Some(bad_ver));
        assert_eq!(cache.decode_attempts(), 3);
        assert!(
            !cache
                .insert_wire(
                    svc_a.clone(),
                    PlayerId(2),
                    &AvatarData {
                        version: bad_ver,
                        bytes: hostile
                    },
                )
                .0
        );
        assert_eq!(cache.decode_attempts(), 3);

        assert!(cache.remove(&svc_a, PlayerId(1)));
        assert!(cache.get(&svc_a, PlayerId(1)).is_none());
        assert_eq!(cache.version(&svc_a, PlayerId(1)), None);
    }

    #[test]
    fn avatar_cache_enforces_lru_cap() {
        use gemdota_coordinator::AvatarBytes;
        let svc = ServiceKey::new("arena", "arena-lru.example");
        let valid = AvatarBytes::new(plain()).expect("valid avatar bytes");
        let mut cache = AvatarCache::default();
        for id in 0..MAX_CACHED_AVATARS as u64 {
            let mut tag = [0u8; 32];
            tag[0] = id as u8;
            let _ = cache.insert_wire(
                svc.clone(),
                PlayerId(id),
                &AvatarData {
                    version: AvatarVersion(tag),
                    bytes: valid.clone(),
                },
            );
        }
        assert_eq!(cache.len(), MAX_CACHED_AVATARS);
        // Touch oldest player 0 so player 1 becomes the LRU victim when inserting one more.
        cache.touch(&svc, PlayerId(0));
        let (_, evicted) = cache.insert_wire(
            svc.clone(),
            PlayerId(999),
            &AvatarData {
                version: AvatarVersion([0xfe; 32]),
                bytes: valid,
            },
        );
        assert_eq!(evicted, vec![(svc.clone(), PlayerId(1))]);
        assert_eq!(cache.len(), MAX_CACHED_AVATARS);
        assert!(cache.get(&svc, PlayerId(0)).is_some());
        assert!(cache.get(&svc, PlayerId(1)).is_none());
        assert!(cache.get(&svc, PlayerId(999)).is_some());
    }
}
