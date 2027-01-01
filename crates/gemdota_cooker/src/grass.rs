//! The grass of a map as cards that stand on its ground. The game scatters one set of cards over
//! every tile, and a card shows where its kind of grass is denser than the threshold it drew. Its
//! view never turns, so what shows is known at cook time, and so is which card is before which.
use super::{
    fields::Fields,
    math::{INV_255, fadd, fmul, fneg, fsub, mix},
    random::RandomStream,
};
use heatel::{
    kv3::Value,
    world::{EntityLump, GRASS_GRID, GrassFile, GrassTile},
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

/// The seed the game scatters its cards with.
const SCATTER_SEED: i32 = 123_456;
/// Cells along a side of a tile at the quality the game picks for a strong machine.
const CELLS: u16 = 8;
const KINDS: usize = heatel::world::GRASS_MATERIALS;
const TILE_SIZE: f64 = 256.0;
/// How far apart the thresholds of neighbouring tiles are, by where a tile stands along each axis.
const TILE_SHIFT: [f64; 2] = [0.013_698_63, 0.005_181_347];
/// Smaller pieces than the world is cut to, for most of a map is out of view.
const PIECE_SIZE: f64 = 4096.0;
/// Where the camera is from what it looks at: to the south of it, 60 degrees up.
const TO_VIEWER: [f64; 3] = [0.0, -0.5, 0.866_025_4];
const INV_PIECE_SIZE: f64 = 1.0 / PIECE_SIZE;
const INV_CELLS: f64 = 0.125;
const INV_THRESHOLDS: f64 = INV_CELLS * INV_CELLS;
const INV_SNORM16: f64 = 1.0 / 32_767.0;
/// Of a byte that stands for a number from -1 to 1.
const INV_SIGNED: f64 = 2.0 * INV_255;

/// How the cards of one kind of grass are cut.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Cut {
    pub width: f64,
    pub height: [f64; 2],
    /// Whether every other card shows its picture turned about.
    pub mirrors: bool,
}

/// One card of the set all tiles share, `at` in parts of a tile.
#[derive(Clone, Copy, Debug)]
struct Card {
    at: [f64; 2],
    mirrored: bool,
    threshold: f64,
    /// Where between the least and the greatest height it is.
    tallness: f64,
}

/// A card as it stands on the map: its corners from the bottom left about, and its colour.
#[derive(Clone, Copy, Debug)]
pub(super) struct Standing {
    pub corners: [[f64; 3]; 4],
    pub mirrored: bool,
    pub tint: [f64; 3],
}

/// The cards of a kind in a piece of the map, the farthest from the viewer first. The kinds are
/// numbered through all the groups of the file.
pub(super) type Pieces = BTreeMap<(usize, [i32; 2]), Vec<Standing>>;

/// Where the grass of `file` stands in the layers of the world that `lumps` start with.
pub(super) fn stand(file: &GrassFile, lumps: &[EntityLump], cuts: &[Cut]) -> Pieces {
    let shown = started_layers(lumps);
    let layers = file.layers.iter();
    let layers = layers.filter(|layer| layer.name.is_empty() || shown.contains(&*layer.name));
    let cards = scatter();
    let mut pieces = Pieces::new();
    for tile in layers.flat_map(|layer| &layer.tiles) {
        let group = usize::from(tile.group) * KINDS;
        for (index, card) in cards.iter().enumerate() {
            let kind = index % KINDS;
            let Some(standing) = place(tile, card, kind, cuts[group + kind]) else {
                continue;
            };
            let [x, y, _] = standing.corners[0];
            let piece = [x, y].map(|axis| libm::floor(fmul(axis, INV_PIECE_SIZE)) as i32);
            pieces
                .entry((group + kind, piece))
                .or_default()
                .push(standing);
        }
    }
    for cards in pieces.values_mut() {
        cards.sort_by_key(|card| Reverse(libm::round(fmul(card.corners[0][1], 256.0)) as i64));
    }
    pieces
}

/// The names of the world layers that are there when a match starts.
fn started_layers(lumps: &[EntityLump]) -> BTreeSet<&str> {
    let entities = lumps.iter().flat_map(|lump| &lump.entities);
    let layers = entities.filter(|own| own.text("classname") == Some("info_world_layer"));
    let started = layers.filter(|own| {
        let flags = own.get("spawnflags").map(Value::unflagged);
        let flags = flags.and_then(|flags| {
            let text = flags.as_str().and_then(|text| text.trim().parse().ok());
            text.or_else(|| flags.as_i64())
        });
        flags.is_some_and(|flags| flags & 1 != 0)
    });
    started.filter_map(|own| own.text("layerName")).collect()
}

/// The set of cards, drawn in the order the game draws it in so that each stands where it does
/// there: one of every kind in each cell, and in each kind as many thresholds, evenly spaced.
fn scatter() -> Vec<Card> {
    let mut random = RandomStream::new(SCATTER_SEED);
    let mut places = Vec::new();
    let mut thresholds = Vec::new();
    for row in 0..CELLS {
        for column in 0..CELLS {
            let nth = row * CELLS + column + 1;
            for _ in 0..KINDS {
                places.push([column, row].map(|cell| {
                    let within = fadd(random.float(-0.5, 0.5), 0.5);
                    fmul(fadd(f64::from(cell), within), INV_CELLS)
                }));
                thresholds.push(fmul(f64::from(nth), INV_THRESHOLDS));
            }
        }
    }
    let cells = i32::from(CELLS * CELLS);
    for _ in 0..2 * cells {
        for kind in 0..KINDS {
            let [one, other] = [(); 2].map(|()| random.int(0, cells - 1) as usize * KINDS + kind);
            thresholds.swap(one, other);
        }
    }
    let cards = places.into_iter().zip(thresholds);
    cards
        .map(|(at, threshold)| dress(&mut random, at, threshold))
        .collect()
}

/// Draws the rest of a card. All numbers go through the few bits a vertex of the game has.
fn dress(random: &mut RandomStream, at: [f64; 2], threshold: f64) -> Card {
    let mirrored = random.int(0, 1) == 0;
    let mut byte = |least| fmul(f64::from(random.int(least, 255)), INV_255);
    // The way it would face for a camera near the ground.
    let _ = [byte(0), byte(0)];
    let tallness = byte(1);
    let whole = |value: f64, steps: f64| libm::trunc(fmul(value, steps));
    Card {
        at: at.map(|part| fmul(whole(part, 32_767.0), INV_SNORM16)),
        mirrored,
        threshold: fmul(whole(threshold, 255.0), INV_255),
        tallness,
    }
}

/// `card` on a tile, unless the grass there is too thin for it to show.
fn place(tile: &GrassTile, card: &Card, kind: usize, cut: Cut) -> Option<Standing> {
    let [origin_x, origin_y] = [0, 1].map(|axis| f64::from(tile.transform[axis][3]));
    let shift = libm::fma(origin_x, TILE_SHIFT[0], fmul(origin_y, TILE_SHIFT[1]));
    let threshold = fadd(card.threshold, shift);
    let threshold = fsub(threshold, libm::floor(threshold));
    let ground = Ground::at(tile, card.at);
    if fmul(ground.density[kind], INV_255) <= threshold {
        return None;
    }
    let lean = turn(tile, [ground.lean[0], ground.lean[1], 0.0]);
    let leaning = length(lean);
    let height = mix(cut.height[0], cut.height[1], card.tallness);
    let half = fmul(0.5, cut.width);
    // For a camera above it each card stands across the way its grass is combed.
    let across = [lean[1], fneg(lean[0])];
    let across = across.map(|part| super::math::fdiv(part, leaning.max(1e-9)));
    let middle = card.at.map(|part| fmul(fsub(part, 0.5), TILE_SIZE));
    let foot = |side: f64| {
        let [x, y] = [0, 1].map(|axis| fadd(middle[axis], fmul(across[axis], fmul(side, half))));
        let turned = turn(tile, [x, y, ground.height]);
        [0, 1, 2].map(|axis| fadd(turned[axis], f64::from(tile.transform[axis][3])))
    };
    // What leans stands less high for it.
    let up = turn(tile, [0.0, 0.0, fmul(height, fsub(1.0, leaning))]);
    let top = |foot: [f64; 3]| [0, 1, 2].map(|k| fadd(fadd(foot[k], up[k]), fmul(lean[k], height)));
    let [left, right] = [foot(-1.0), foot(1.0)];
    let bright = fmul(ground.brightness, INV_255);
    Some(Standing {
        corners: [left, right, top(right), top(left)],
        mirrored: cut.mirrors && card.mirrored,
        tint: ground.tint.map(|part| fmul(fmul(part, INV_255), bright)),
    })
}

/// What the points of a tile come to between them.
struct Ground {
    height: f64,
    density: [f64; KINDS],
    lean: [f64; 2],
    brightness: f64,
    tint: [f64; 3],
}

impl Ground {
    /// `at` in parts of the tile, whose points go from edge to edge.
    fn at(tile: &GrassTile, at: [f64; 2]) -> Self {
        let last = GRASS_GRID - 1;
        let [(left, x), (low, y)] = at.map(|part| {
            let point = fmul(part, last as f64).clamp(0.0, last as f64);
            let before = (libm::floor(point) as usize).min(last - 1);
            (before, fsub(point, before as f64))
        });
        let blend = |value: &dyn Fn(usize) -> f64| {
            let row = |row: usize| {
                let first = row * GRASS_GRID + left;
                mix(value(first), value(first + 1), x)
            };
            mix(row(low), row(low + 1), y)
        };
        let signed = |value: u8| fsub(fmul(f64::from(value), INV_SIGNED), 1.0);
        let skew = &tile.skew_brightness;
        Self {
            height: blend(&|point| f64::from(tile.height[point])),
            density: std::array::from_fn(|kind| {
                blend(&|point| f64::from(tile.density[point][kind]))
            }),
            lean: [0, 1].map(|axis| blend(&|point| signed(skew[point][axis]))),
            brightness: blend(&|point| f64::from(skew[point][2])),
            tint: [0, 1, 2].map(|part| blend(&|point| f64::from(tile.tint[point][part]))),
        }
    }
}

/// A direction of the tile in the world.
fn turn(tile: &GrassTile, [x, y, z]: [f64; 3]) -> [f64; 3] {
    tile.transform.map(|row| {
        let [a, b, c, _] = row.map(f64::from);
        libm::fma(a, x, libm::fma(b, y, fmul(c, z)))
    })
}

fn length([x, y, z]: [f64; 3]) -> f64 {
    libm::sqrt(libm::fma(x, x, libm::fma(y, y, fmul(z, z))))
}

/// The way a card faces along, for its picture to be lit by.
pub(super) fn along(card: &Standing) -> [f64; 3] {
    let [left, right, ..] = card.corners;
    let way = [0, 1, 2].map(|axis| fadd(right[axis], fneg(left[axis])));
    let length = length(way).max(1e-9);
    way.map(|part| super::math::fdiv(part, length))
}

/// Whether the viewer looks at the back of a card.
pub(super) fn is_turned_away(card: &Standing) -> bool {
    let [left, right, top, _] = card.corners;
    let side = |from: [f64; 3], to: [f64; 3]| [0, 1, 2].map(|axis| fsub(to[axis], from[axis]));
    let ([ax, ay, az], [bx, by, bz]) = (side(left, right), side(right, top));
    let faces = [
        fsub(fmul(ay, bz), fmul(az, by)),
        fsub(fmul(az, bx), fmul(ax, bz)),
        fsub(fmul(ax, by), fmul(ay, bx)),
    ];
    let toward = faces.into_iter().zip(TO_VIEWER);
    toward.fold(0.0, |sum, (part, way)| libm::fma(part, way, sum)) < 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_one_card_in_each_cell_and_each_threshold_once() {
        let cards = scatter();
        assert_eq!(cards.len(), usize::from(CELLS * CELLS) * KINDS);
        for kind in 0..KINDS {
            let cards = cards.iter().skip(kind).step_by(KINDS);
            let cell = |card: &Card| card.at.map(|part| libm::floor(fmul(part, 8.0)) as u8);
            let cells: BTreeSet<_> = cards.clone().map(cell).collect();
            // A few stand right on the edge of theirs once their place is cut to its bits.
            assert!(cells.len() >= 60, "{}", cells.len());
            let thresholds: BTreeSet<_> = cards.map(|card| card.threshold.to_bits()).collect();
            assert_eq!(thresholds.len(), usize::from(CELLS * CELLS));
        }
    }

    /// A file of one tile that is the same all over: how dense its second kind is, and combed so
    /// that it leans all the way to the east.
    fn meadow(density: u8) -> GrassFile {
        const NAME: usize = 260;
        let mut bytes = Vec::new();
        bytes.extend([2_u32, 1, 1].map(u32::to_le_bytes).concat());
        bytes.resize(bytes.len() + (KINDS + 1) * NAME, 0);
        bytes.extend(1_u32.to_le_bytes());
        let rows = [
            [1.0, 0.0, 0.0, 512.0],
            [0.0, 1.0, 0.0, 256.0],
            [0.0, 0.0, 1.0, 100.0_f32],
        ];
        bytes.extend(rows.iter().flatten().flat_map(|value| value.to_le_bytes()));
        bytes.extend(256_u32.to_le_bytes());
        bytes.extend([0; 4]);
        // The height of 28 as half a float.
        bytes.extend([0x4F00_u16.to_le_bytes(); 256].concat());
        // Blocks of one colour each: red, the density as green, blue, alpha.
        let green = u16::from(density >> 2) << 5;
        let [low, high] = green.to_le_bytes();
        let block = [0, 0, 0, 0, 0, 0, 0, 0, low, high, low, high, 0, 0, 0, 0];
        bytes.extend([block; 16].concat());
        bytes.extend([[255_u8, 128, 255]; 256].concat());
        bytes.extend([[0xFF_u8, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]; 16].concat());
        GrassFile::read(&bytes, &mut heatel::Budget::new(1 << 20)).unwrap()
    }

    #[test]
    fn grass_grows_as_thick_as_it_is_painted_and_leans_the_way_it_is_combed() {
        let cut = Cut {
            width: 32.0,
            height: [20.0, 40.0],
            mirrors: true,
        };
        let grown = |density| {
            let pieces = stand(&meadow(density), &[], &[cut; KINDS]);
            assert!(pieces.keys().all(|&(kind, _)| kind == 1));
            pieces.into_values().flatten().collect::<Vec<_>>()
        };
        assert!(grown(0).is_empty());
        let few = grown(96).len();
        let many = grown(255);
        assert!((20..=28).contains(&few), "{few}");
        assert!(many.len() >= 63, "{}", many.len());
        for card in &many {
            let [left, right, top, _] = card.corners;
            assert_eq!([left[2], right[2]], [128.0; 2]);
            // Across the way it leans, as wide as it is cut.
            assert!(libm::fabs(fsub(right[0], left[0])) < 0.2, "{card:?}");
            assert!(
                libm::fabs(fsub(fsub(left[1], right[1]), 32.0)) < 0.01,
                "{card:?}"
            );
            assert!(fsub(top[0], right[0]) > 19.0, "{card:?}");
            assert_eq!(card.tint, [1.0; 3]);
        }
        // They lie flat, so what is in view of one depends on which side its foot runs along.
        for card in &many {
            let [left, right, ..] = card.corners;
            assert_eq!(is_turned_away(card), right[1] > left[1], "{card:?}");
        }
        let farthest_first =
            |pair: &[Standing]| pair[0].corners[0][1] >= fsub(pair[1].corners[0][1], 0.01);
        assert!(many.windows(2).all(farthest_first));
    }
}
