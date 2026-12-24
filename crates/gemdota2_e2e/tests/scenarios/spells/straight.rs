//! What flies straight ahead over the round stone in the middle of the stage, which stands a little
//! out of the ground around it: on which rows of pixels it is drawn, beside those of build 7029.
use super::{films, moments};
use gemdota2_testkit::{Expected, expect};

/// The rows of pixels that are kept of each picture of a stage.
const BAND: std::ops::Range<usize> = 480..545;
/// So many columns next to one another are looked at as one.
const COLUMNS: usize = 12;
/// How far a line may be from where it is on the picture of the game, in pixels. The straight arrow of
/// the game itself is up to 1.3 pixels higher in one place than in another.
const ABOUT_A_PIXEL: f32 = 1.5;

/// A strip of a picture, [`BAND`] high.
pub(super) struct Band {
    width: usize,
    pixels: Vec<[f32; 3]>,
}

impl Band {
    pub fn of([width, _]: [u32; 2], rgba8: &[u8]) -> Self {
        let width = width as usize;
        let rows = &rgba8[BAND.start * width * 4..BAND.end * width * 4];
        let pixels = rows.as_chunks::<4>().0.iter();
        Self {
            width,
            pixels: pixels.map(|p| [p[0], p[1], p[2]].map(f32::from)).collect(),
        }
    }

    /// By how much each row differs from `before` in what `stands_out`, from a column on.
    fn line(&self, before: &Self, from: usize, stands_out: fn([f32; 3]) -> f32) -> Vec<f32> {
        let differs = |at: usize| {
            let [own, was] = [self, before].map(|band| band.pixels[at]);
            stands_out(std::array::from_fn(|channel| own[channel] - was[channel]))
        };
        let row = |row: usize| {
            let columns = (from..from + COLUMNS).map(|column| differs(row * self.width + column));
            columns.sum::<f32>() / COLUMNS as f32
        };
        (0..BAND.len()).map(row).collect()
    }

    /// The row that a thin bright line runs along there, to a part of a pixel.
    fn row_of(&self, before: &Self, from: usize, stands_out: fn([f32; 3]) -> f32) -> f32 {
        const HALF_AS_WIDE: usize = 3;
        let line = self.line(before, from, stands_out);
        let mut sorted = line.clone();
        sorted.sort_by(f32::total_cmp);
        let usual = sorted[line.len() / 2];
        let brightest = (0..line.len()).max_by(|&one, &other| line[one].total_cmp(&line[other]));
        let brightest = brightest.expect("a row");
        let least = (line[brightest] - usual) * 0.35;
        let near = brightest.saturating_sub(HALF_AS_WIDE)..=brightest + HALF_AS_WIDE;
        let near = near.filter(|row| *row < line.len());
        let shares = near.map(|row| (row, (line[row] - usual - least).max(0.0)));
        let [sum, weight] = shares.fold([0.0; 2], |[sum, weight], (row, share)| {
            [sum + row as f32 * share, weight + share]
        });
        BAND.start as f32 + sum / weight
    }
}

/// A line on a picture: how it stands out from the ground, and from which columns on it is on which
/// row of the picture of the game.
struct Line {
    picture: (&'static str, u32),
    stands_out: fn([f32; 3]) -> f32,
    rows: &'static [(usize, f32)],
}

const LINES: [Line; 3] = [
    // The trail is green. It goes up by four pixels at the rim of the stone and down again past it.
    Line {
        picture: ("windrunner_powershot", 1450),
        stands_out: |[_, green, blue]| green - blue,
        rows: &[
            (760, 507.6),
            (780, 507.9),
            (800, 507.2),
            (820, 506.6),
            (840, 505.3),
            (860, 504.2),
            (880, 503.9),
            (900, 503.5),
            (920, 503.0),
            (940, 503.7),
            (960, 504.0),
            (980, 505.2),
            (1000, 506.6),
            (1020, 507.1),
            (1060, 507.1),
            (1100, 507.1),
            (1140, 507.1),
            (1180, 507.2),
        ],
    },
    // The arrow itself, over the stone and past it.
    Line {
        picture: ("mirana_arrow", 1100),
        stands_out: any_way,
        rows: &[
            (900, 523.9),
            (920, 522.6),
            (940, 523.4),
            (960, 523.0),
            (980, 522.8),
            (1000, 522.9),
        ],
    },
    Line {
        picture: ("mirana_arrow", 1400),
        stands_out: any_way,
        rows: &[
            (1100, 526.1),
            (1120, 525.8),
            (1140, 525.6),
            (1160, 526.1),
            (1180, 525.8),
        ],
    },
];

fn any_way(by: [f32; 3]) -> f32 {
    by.into_iter()
        .fold(0.0, |most, channel| most.max(channel.abs()))
}

/// The trail once dipped at the rim of the stone, by thirty pixels, and then ran straight through it.
#[test]
fn what_flies_over_the_round_stone_rises_with_it_as_in_the_game() {
    let off = LINES.iter().flat_map(|line| {
        let (id, after) = line.picture;
        let mut taken = moments().map(|(stage, after)| (stage.id, after));
        let index = taken.position(|own| own == line.picture);
        let bands = films()
            .iter()
            .flat_map(|film| film.bands.iter().map(|band| (band, &film.before_band)));
        let (band, before) = bands
            .into_iter()
            .nth(index.expect("a moment of the game"))
            .expect("as many bands as moments");
        let ours = line
            .rows
            .iter()
            .map(|&(column, game)| (column, band.row_of(before, column, line.stands_out), game));
        let ours: Vec<_> = ours.collect();
        println!("{id} {after}: {ours:.1?}");
        let off = ours
            .into_iter()
            .filter(|(_, ours, game)| (ours - game).abs() > ABOUT_A_PIXEL);
        off.map(move |(column, ours, game)| (id, after, column, ours, game))
            .collect::<Vec<_>>()
    });
    expect(
        off.collect::<Vec<_>>(),
        Expected::contract(
            "each line is on the row of pixels it has on the picture of build 7029",
            Vec::new(),
        ),
    );
}
