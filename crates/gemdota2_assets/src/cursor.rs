//! The pictures of the mouse cursor.
use crate::{
    Error, Result,
    wire::{tags, wire},
};

/// The largest side of a picture. What the game has of 1280 pixels is not meant to be shown.
pub const MAX_CURSOR_SIDE: u16 = 128;

tags! {
    pub enum CursorKind {
        Dashboard = 0,
        Text = 1,
        Default = 2,
        Ally = 3,
        Enemy = 4,
        Move = 5,
        Attack = 6,
        AttackAlly = 7,
        AttackEnemy = 8,
        AttackIllegal = 9,
        Spell = 10,
        SpellAlly = 11,
        SpellEnemy = 12,
        SpellIllegal = 13,
        SpellWalk = 14,
        LearnAbility = 15,
        Buy = 16,
        CannotBuy = 17,
        HandClosed = 18,
        ItemDrop = 19,
    }
}

impl CursorKind {
    /// Each with the name of its files, `resource/cursor/cursor_NAME.bmp`.
    pub const FILES: [(Self, &str); 20] = [
        (Self::Dashboard, "db_default"),
        (Self::Text, "db_ibeam"),
        (Self::Default, "default"),
        (Self::Ally, "default_team"),
        (Self::Enemy, "default_enemy"),
        (Self::Move, "move"),
        (Self::Attack, "attack_default"),
        (Self::AttackAlly, "attack_team"),
        (Self::AttackEnemy, "attack_enemy"),
        (Self::AttackIllegal, "attack_illegal"),
        (Self::Spell, "spell_default"),
        (Self::SpellAlly, "spell_team"),
        (Self::SpellEnemy, "spell_enemy"),
        (Self::SpellIllegal, "spell_illegal"),
        (Self::SpellWalk, "spell_walkto"),
        (Self::LearnAbility, "learn_ability"),
        (Self::Buy, "buy"),
        (Self::CannotBuy, "cannot_buy"),
        (Self::HandClosed, "hand_closed"),
        (Self::ItemDrop, "item_drop"),
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        Self::FILES[self as usize].1
    }

    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut files = Self::FILES.into_iter();
        files.find_map(|(kind, file)| (file == name).then_some(kind))
    }
}

/// One of the sizes that a cursor is drawn in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorImage {
    pub kind: CursorKind,
    /// Width and height in pixels.
    pub side: u16,
    /// The pixel that points.
    pub spot: [u16; 2],
    /// Rows from the top, with colours that are not multiplied by their cover.
    pub rgba: Vec<u8>,
}
wire!(CursorImage {
    kind,
    side,
    spot,
    rgba
});

impl CursorImage {
    pub fn validate(&self) -> Result<()> {
        let side = usize::from(self.side);
        let is_whole = self.rgba.len() == side * side * 4;
        let points_inside = self.spot.iter().all(|&spot| spot < self.side);
        if self.side == 0 || self.side > MAX_CURSOR_SIDE || !is_whole || !points_inside {
            return Err(Error::Invalid("cursor"));
        }
        Ok(())
    }

    /// The picture of `kind` that is `side` pixels wide and high. As in the game, it is made of the
    /// smallest one that is not smaller, or else of the largest there is.
    #[must_use]
    pub fn sized(images: &[Self], kind: CursorKind, side: u16) -> Option<Self> {
        let side = side.clamp(1, MAX_CURSOR_SIDE);
        let of_kind = || images.iter().filter(|image| image.kind == kind);
        let source = of_kind()
            .filter(|image| image.side >= side)
            .min_by_key(|image| image.side)
            .or_else(|| of_kind().max_by_key(|image| image.side))?;
        Some(source.scaled(side))
    }

    fn scaled(&self, side: u16) -> Self {
        if side == self.side {
            return self.clone();
        }
        let [from, to] = [self.side, side].map(u32::from);
        // The middle of a pixel in the source, in 256ths, and the two source pixels it lies between.
        let between = |n: u32| {
            let at = ((2 * n + 1) * from * 128 / to).saturating_sub(128);
            [
                (at / 256, 256 - at % 256),
                ((at / 256 + 1).min(from - 1), at % 256),
            ]
        };
        let mut rgba = Vec::with_capacity((to * to * 4) as usize);
        for (y, x) in (0..to).flat_map(|y| (0..to).map(move |x| (y, x))) {
            let mut sum = [0_u64; 4];
            for (row, down) in between(y) {
                for (column, across) in between(x) {
                    let start = ((row * from + column) * 4) as usize;
                    let pixel = &self.rgba[start..start + 4];
                    let cover = u64::from(pixel[3]) * u64::from(down * across);
                    for channel in 0..3 {
                        sum[channel] += u64::from(pixel[channel]) * cover;
                    }
                    sum[3] += cover;
                }
            }
            let cover = sum[3].max(1);
            rgba.extend(sum[..3].iter().map(|&c| ((c + cover / 2) / cover) as u8));
            rgba.push(((sum[3] + 32_768) / 65_536) as u8);
        }
        let spot = self.spot.map(|spot| (u32::from(spot) * to / from) as u16);
        Self {
            kind: self.kind,
            side,
            spot,
            rgba,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(kind: CursorKind, side: u16, colour: [u8; 4]) -> CursorImage {
        CursorImage {
            kind,
            side,
            spot: [side / 2; 2],
            rgba: colour.repeat(usize::from(side) * usize::from(side)),
        }
    }

    #[test]
    fn a_cursor_is_made_of_the_smallest_picture_that_is_not_smaller() {
        let red = [255, 0, 0, 255];
        let images: Vec<_> = [32, 48, 72]
            .map(|side| picture(CursorKind::Spell, side, [side as u8, 0, 0, 255]))
            .into();
        for (asked, made_of) in [(20, 32), (32, 32), (33, 48), (64, 72), (72, 72), (96, 72)] {
            let sized = CursorImage::sized(&images, CursorKind::Spell, asked).unwrap();
            assert_eq!((sized.side, sized.rgba[0]), (asked, made_of), "{asked}");
            assert_eq!(sized.spot, [asked / 2; 2], "{asked}");
            sized.validate().unwrap();
        }
        assert_eq!(CursorImage::sized(&images, CursorKind::Text, 32), None);
        assert_eq!(picture(CursorKind::Text, 32, red).scaled(32).rgba[..4], red);
    }

    #[test]
    fn every_cursor_is_found_by_its_name() {
        for (kind, name) in CursorKind::FILES {
            assert_eq!((kind.name(), CursorKind::named(name)), (name, Some(kind)));
        }
        assert_eq!(CursorKind::named("coach"), None);
    }

    #[test]
    fn a_smaller_cursor_does_not_mix_the_colour_of_what_is_not_seen() {
        // Every other column is seen, and the rest is bright green without cover.
        let mut image = picture(CursorKind::Default, 4, [0, 255, 0, 0]);
        for pixel in image.rgba.as_chunks_mut::<8>().0 {
            pixel[..4].copy_from_slice(&[200, 0, 0, 255]);
        }
        let half = image.scaled(2);
        for pixel in half.rgba.as_chunks::<4>().0 {
            assert_eq!(*pixel, [200, 0, 0, 128]);
        }
    }

    #[test]
    fn a_cursor_that_points_outside_or_lacks_pixels_is_refused() {
        let good = picture(CursorKind::Default, 32, [0; 4]);
        good.validate().unwrap();
        for bad in [
            CursorImage {
                spot: [32, 0],
                ..good.clone()
            },
            CursorImage {
                rgba: vec![0; 5],
                ..good.clone()
            },
            CursorImage {
                side: 0,
                rgba: Vec::new(),
                ..good.clone()
            },
            picture(CursorKind::Default, MAX_CURSOR_SIDE + 1, [0; 4]),
        ] {
            assert!(matches!(bad.validate(), Err(Error::Invalid("cursor"))));
        }
    }
}
