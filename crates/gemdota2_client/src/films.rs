//! The films that play on the screen, decoded as they are watched.
use gemdota2_assets::{AssetState, Assets, BootDescriptor, Link, Pack, SourcePanorama};
use gemdota2_draw::{FilmPicture, MAX_FILMS, ResidencyKey};
use gemdota2_video::{Film, Player};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Films play from their start whenever they come on the screen, round and round.
#[derive(Default)]
pub(crate) struct Films {
    playing: Vec<Playing>,
    /// Heroes whose film cannot be played, so nobody tries again with every frame.
    broken: BTreeSet<Arc<str>>,
    /// What is still to be loaded for those on the screen.
    awaited: Vec<Link<SourcePanorama>>,
    /// Pictures of the client's own that stand still, by their names.
    stills: BTreeMap<Arc<str>, FilmPicture>,
}

struct Playing {
    hero: Arc<str>,
    started_at_micros: u64,
    player: Player,
    /// None before the first frame that is meant to be seen.
    picture: Option<FilmPicture>,
}

impl Playing {
    fn start(hero: &Arc<str>, bytes: &[u8], at_micros: u64) -> Result<Self, gemdota2_video::Error> {
        let film = Film::read(bytes.into())?;
        let mut playing = Self {
            hero: Arc::clone(hero),
            started_at_micros: at_micros,
            player: Player::new(Arc::new(film)),
            picture: None,
        };
        playing.go_on(at_micros)?;
        Ok(playing)
    }

    fn go_on(&mut self, at_micros: u64) -> Result<(), gemdota2_video::Error> {
        let since_start = at_micros.saturating_sub(self.started_at_micros);
        if let Some(shown) = self.player.show(since_start)? {
            let size = shown.size.map(|side| side as u32);
            let pixels = shown.rgba().into();
            let number = (self.player.decoded_count() as u64).to_le_bytes();
            let key = ResidencyKey::from_tagged(&number, self.hero.as_bytes());
            self.picture = Some(FilmPicture { size, key, pixels });
        }
        Ok(())
    }
}

impl Films {
    /// Films on the screen that are not loaded.
    pub fn awaited(&self) -> &[Link<SourcePanorama>] {
        &self.awaited
    }

    /// Have a picture of the client's own at hand under a name, or let go of it.
    pub fn set_still(&mut self, name: &str, picture: Option<FilmPicture>) {
        match picture {
            Some(picture) => self.stills.insert(name.into(), picture),
            None => self.stills.remove(name),
        };
    }

    /// The pictures of the films of `heroes` at a time, in the same order. One that is not there
    /// yet has none, and plays from its start once it is.
    pub fn show(
        &mut self,
        heroes: &[Arc<str>],
        at_micros: u64,
        descriptor: Option<&BootDescriptor>,
        store: Option<(&Pack, &Assets)>,
    ) -> [Option<FilmPicture>; MAX_FILMS] {
        self.awaited.clear();
        self.playing
            .retain(|playing| heroes.contains(&playing.hero));
        let mut pictures = [const { None }; MAX_FILMS];
        for (hero, picture) in heroes.iter().zip(&mut pictures) {
            if let Some(still) = self.stills.get(hero) {
                *picture = Some(still.clone());
                continue;
            }
            if self.broken.contains(hero) {
                continue;
            }
            let known = self
                .playing
                .iter()
                .position(|playing| playing.hero == *hero);
            let result = match (known, store) {
                (Some(at), _) => self.playing[at].go_on(at_micros).map(|()| Some(at)),
                (None, Some((pack, assets))) => {
                    let Some(link) = film_of(descriptor, hero) else {
                        continue;
                    };
                    match pack.key(link).map(|key| assets.get(key)) {
                        Some(AssetState::Ready(file)) => {
                            let started = Playing::start(hero, file.bytes.as_slice(), at_micros);
                            started.map(|playing| {
                                self.playing.push(playing);
                                Some(self.playing.len() - 1)
                            })
                        }
                        Some(AssetState::Pending) => {
                            self.awaited.push(link);
                            Ok(None)
                        }
                        Some(AssetState::Missing(_)) | None => Ok(None),
                    }
                }
                (None, None) => Ok(None),
            };
            match result {
                Ok(at) => *picture = at.and_then(|at| self.playing[at].picture.clone()),
                Err(error) => {
                    tracing::warn!(%error, %hero, "the film of a hero cannot be played");
                    self.playing.retain(|playing| playing.hero != *hero);
                    self.broken.insert(Arc::clone(hero));
                }
            }
        }
        pictures
    }
}

fn film_of(descriptor: Option<&BootDescriptor>, hero: &str) -> Option<Link<SourcePanorama>> {
    let id = dotaoss_core::HEROES.iter().find(|def| def.key == hero)?.id;
    let art = &descriptor?.hero_art;
    let at = art.binary_search_by_key(&id.0, |art| art.hero_id).ok()?;
    art[at].film
}

#[cfg(test)]
mod tests {
    use super::Playing;
    use std::sync::Arc;

    /// Two pictures of one grey, 16 pixels wide, 40 ms apart. Nobody is meant to see the first.
    const HIDDEN_FIRST: &str = concat!(
        "185380671000006e1549a9661000000a44891000000442f000001654ae6b1000000fae1000000a8610000005",
        "565f5650381f43b6751000003de71000000100a310000017810000000001009d012a100010000000fe080024",
        "52d000a31000001681002800b101000003f800300048981818016400cd00",
    );

    fn bytes(hex: &str) -> Vec<u8> {
        let digit = |digit: &u8| (*digit as char).to_digit(16).expect("a digit") as u8;
        let pairs = hex.as_bytes().as_chunks::<2>().0;
        pairs
            .iter()
            .map(|[high, low]| digit(high) << 4 | digit(low))
            .collect()
    }

    #[test]
    fn a_film_has_no_picture_until_the_first_that_is_meant_to_be_seen() {
        let hero = Arc::from("a_hero");
        let film = bytes(HIDDEN_FIRST);
        let mut playing = Playing::start(&hero, &film, 1_000_000).expect("a sound film");
        assert_eq!(playing.picture, None);
        playing.go_on(1_039_000).expect("a sound film");
        assert_eq!(playing.picture, None);
        playing.go_on(1_040_000).expect("a sound film");
        let shown = playing.picture.expect("the second picture");
        assert_eq!((shown.size, shown.pixels.len()), ([16; 2], 16 * 16 * 4));
    }
}
