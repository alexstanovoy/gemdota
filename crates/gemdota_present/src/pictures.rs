//! The pictures of the interface that are put on the GPU as soon as their files are loaded, ahead of
//! the frame that first shows them.
use gemdota_assets::{BucketId, BucketRole, Pack};
use gemdota_client::overlay_pages::OverlayPageSource;

/// The slots of such pictures with the bucket of each. Slots are only ever added, and a picture never
/// moves within its pack, so each slot is looked up once and not in every frame.
#[derive(Debug, Default)]
pub(crate) struct EagerPictures {
    /// The graph of the pack and the generation of the slots that were looked up.
    source: Option<([u8; 32], u64)>,
    seen: usize,
    found: Vec<(usize, BucketId)>,
}

impl EagerPictures {
    /// Looks up the slots that were added since the last call.
    pub(crate) fn follow(&mut self, pack: &Pack, generation: u64, entries: &[OverlayPageSource]) {
        let source = Some((pack.graph(), generation));
        if self.source != source || entries.len() < self.seen {
            *self = Self {
                source,
                ..Self::default()
            };
        }
        let added = entries.iter().enumerate().skip(self.seen);
        self.found.extend(added.filter_map(|(slot, entry)| {
            let bucket = eager_bucket(pack, entry)?;
            Some((slot, bucket))
        }));
        self.seen = entries.len();
    }

    /// In the order of their slots.
    pub(crate) fn found(&self) -> &[(usize, BucketId)] {
        &self.found
    }
}

fn eager_bucket(pack: &Pack, entry: &OverlayPageSource) -> Option<BucketId> {
    let OverlayPageSource::Pack(link) = entry else {
        return None;
    };
    let bucket = pack.entry_bucket(pack.lookup(link.id())?)?;
    let role = pack.buckets().get(bucket.index())?.role;
    matches!(
        role,
        BucketRole::Menu | BucketRole::Scene | BucketRole::MatchCore
    )
    .then_some(bucket)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota_assets::{
        BucketSpec, Codec, Identity, Link, PartitionLayout, Texture, TextureParts, Tier, Writer,
        texture::{Format, Packing},
    };

    const ROLES: [BucketRole; 5] = [
        BucketRole::MatchCore,
        BucketRole::Hero,
        BucketRole::Menu,
        BucketRole::UiExtras,
        BucketRole::Scene,
    ];

    fn picture(number: u8) -> Link<Texture> {
        Link::from_digest([number; 16])
    }

    fn texture(shade: u8) -> Texture {
        Texture::new(TextureParts {
            format: Format::Bc3,
            packing: Packing::Plain,
            srgb: true,
            extent: [4, 4],
            display: [4, 4],
            layers: 1,
            cube: false,
            volume: false,
            levels: vec![vec![shade; 16]],
            sequences: Vec::new(),
        })
        .expect("a valid texture")
    }

    /// One picture in a bucket of each of `ROLES`, numbered from one.
    fn pack(shade: u8) -> Pack {
        let identity = Identity::new([1; 32], [2; 32], [3; 32], Tier::Bc);
        let mut writer = Writer::new(identity, 4 << 20).expect("a writer");
        let mut buckets = Vec::new();
        for (number, role) in (1..).zip(ROLES) {
            writer
                .insert(picture(number), &texture(shade + number))
                .expect("a picture that is new");
            buckets.push(BucketSpec {
                name: format!("bucket_{number}"),
                role,
                primary: vec![picture(number).id()],
                extra: Vec::new(),
                deps: Vec::new(),
            });
        }
        let layout = PartitionLayout {
            buckets,
            plans: Vec::new(),
            maps: Vec::new(),
            heroes: Vec::new(),
            units: Vec::new(),
            scenes: Vec::new(),
            ui_particles: Vec::new(),
            boot_descriptor: None,
            match_descriptor: None,
        };
        let encoded = writer
            .finish_partitioned(layout, |raw| Ok((Codec::Raw, raw.to_vec())))
            .expect("an encoded pack");
        Pack::open_manifest(&encoded.manifest, Some(encoded.root_b3), Some(identity))
            .expect("a readable pack")
    }

    fn entries(numbers: impl IntoIterator<Item = u8>) -> Vec<OverlayPageSource> {
        let pictures = numbers
            .into_iter()
            .map(|number| OverlayPageSource::Pack(picture(number)));
        std::iter::once(OverlayPageSource::GlyphAtlas)
            .chain(pictures)
            .collect()
    }

    /// What a look at each slot tells.
    fn looked_up(pack: &Pack, entries: &[OverlayPageSource]) -> Vec<(usize, BucketId)> {
        let slots = entries.iter().enumerate();
        slots
            .filter_map(|(slot, entry)| Some((slot, eager_bucket(pack, entry)?)))
            .collect()
    }

    #[test]
    fn only_pictures_of_menus_scenes_and_the_match_are_put_up_ahead_of_time() {
        let pack = pack(0);
        let mut pictures = EagerPictures::default();
        pictures.follow(&pack, 0, &entries([1, 2, 3, 4, 5, 99]));
        assert_eq!(
            pictures.found(),
            [(1, BucketId(0)), (3, BucketId(2)), (5, BucketId(4))]
        );
    }

    #[test]
    fn slots_that_are_added_one_by_one_are_found_as_if_all_were_looked_up_again() {
        let pack = pack(0);
        let all = entries([5, 4, 3, 2, 1, 3]);
        let mut pictures = EagerPictures::default();
        for count in 1..=all.len() {
            for _ in 0..2 {
                pictures.follow(&pack, 0, &all[..count]);
                assert_eq!(pictures.found(), looked_up(&pack, &all[..count]));
            }
        }
    }

    #[test]
    fn other_slots_and_another_pack_are_looked_up_anew() {
        let (pack_before, pack_after) = (pack(0), pack(40));
        assert_ne!(pack_before.graph(), pack_after.graph());
        let mut pictures = EagerPictures::default();
        pictures.follow(&pack_before, 0, &entries([1, 3]));

        let others = entries([2, 5, 4]);
        pictures.follow(&pack_before, 1, &others);
        assert_eq!(pictures.found(), looked_up(&pack_before, &others));

        let more = entries([2, 5, 4, 1]);
        pictures.follow(&pack_after, 1, &more);
        assert_eq!(pictures.found(), looked_up(&pack_after, &more));
        assert_eq!(pictures.seen, more.len());
    }
}
