//! The trees of a map as a match has them: which are down, which were put up, and what plays where
//! one falls. A match numbers its trees by an order of its own, so both are joined by place.
use dotaoss_proto::{EventKind, MapId, Vec2};
use gemdota2_assets::{NamedParticle, StaticPropInstance, TreeFall, TreeSpot, World};
use gemdota2_draw::Forest;
use gemdota2_engine::api::{GameTime, TerrainGrid, TickContext, WorldFrame};
use std::collections::{BTreeMap, VecDeque};

/// How far the place of a tree in a match may be off from that on its map, which has fractions.
const PLACE_TOLERANCE: i32 = 1;
/// Farther than a tree put up during a match reaches from its place.
const PLANTED_TREE_REACH: u16 = 512;
/// Most falls kept between two frames: the last ones, which are not over yet.
const MAX_FALLS: usize = 64;

/// A tree that came down, and the effect it does so with.
#[derive(Clone, Debug, PartialEq)]
pub struct Fall {
    pub at: Vec2,
    pub when: GameTime,
    pub system: String,
    pub skin: u32,
    /// How the tree stood, as a quaternion.
    pub rotation: [f32; 4],
}

#[derive(Debug, Default)]
pub struct Trees {
    map: Option<MapId>,
    /// By the number a match has for a tree. None for one its map does not have.
    spots: Vec<Option<TreeSpot>>,
    /// The group and the rotation of the tree at a place of the match, and how each group falls.
    stands: BTreeMap<[i32; 2], (u32, [f32; 4])>,
    falls_with: Vec<Option<TreeFall>>,
    /// How the others fall.
    any_falls_with: Option<NamedParticle>,
    falls: VecDeque<Fall>,
}

impl Trees {
    /// Joins the trees of `world` to those a match on `map` has.
    pub fn join(&mut self, map: MapId, world: &World) {
        let shift = world.map_frame.map_or([0, 0], |frame| frame.sim_offset);
        let mut places = BTreeMap::new();
        for (group, tree) in (0_u32..).zip(&world.trees) {
            for (tree, instance) in (0_u32..).zip(&tree.standing.instances) {
                let place = [0, 1].map(|axis| (instance.origin_q16[axis] >> 16) + shift[axis]);
                places.insert(place, TreeSpot { group, tree });
            }
        }
        let trees = dotaoss_core::terrain_of(dotaoss_core::map_of(map)).tree_positions();
        let trees: Vec<_> = trees.into_iter().map(whole).collect();
        self.spots = trees.iter().map(|&at| nearest(&places, at)).collect();
        let joined = trees.iter().zip(&self.spots);
        self.stands = joined
            .filter_map(|(&at, spot)| {
                let TreeSpot { group, tree } = (*spot)?;
                let trees = &world.trees.get(group as usize)?.standing.instances;
                Some((at, (group, trees.get(tree as usize)?.rotation)))
            })
            .collect();
        let absent = self.spots.iter().filter(|spot| spot.is_none()).count();
        if absent > 0 {
            tracing::warn!(map = map.0, absent, "the map lacks trees of the match");
        }
        let falls_with = world.trees.iter().map(|tree| tree.fall.clone());
        self.falls_with = falls_with.collect();
        self.any_falls_with.clone_from(&world.tree_fall);
        self.map = Some(map);
    }

    pub fn observe_tick(&mut self, ctx: &TickContext<'_>) {
        for fact in ctx.facts() {
            let (EventKind::TreeFelled { at, .. }, Some(when)) = (fact.event(), fact.game_time())
            else {
                continue;
            };
            if let Some(fall) = self.fall(*at, when) {
                self.keep(fall);
            }
        }
    }

    fn keep(&mut self, fall: Fall) {
        if self.falls.len() == MAX_FALLS {
            self.falls.pop_front();
        }
        self.falls.push_back(fall);
    }

    fn fall(&self, at: Vec2, when: GameTime) -> Option<Fall> {
        let stood = self.stands.get(&whole(at));
        let own = stood.and_then(|&(group, _)| self.falls_with.get(group as usize)?.as_ref());
        let effect = own
            .map(|own| &own.effect)
            .or(self.any_falls_with.as_ref())?;
        let system = effect.path.as_str();
        Some(Fall {
            at,
            when,
            system: system.strip_suffix("_c").unwrap_or(system).to_owned(),
            skin: own.map_or(0, |own| own.skin),
            rotation: stood.map_or([0.0, 0.0, 0.0, 1.0], |&(_, rotation)| rotation),
        })
    }

    /// The effects the trees of the joined map fall apart with.
    pub fn effects(&self) -> impl Iterator<Item = &NamedParticle> {
        let own = self.falls_with.iter().flatten().map(|fall| &fall.effect);
        own.chain(&self.any_falls_with)
    }

    /// Forgets what fell in a match that is over or was taken to another time.
    pub fn forget_falls(&mut self) {
        self.falls.clear();
    }

    pub fn take_falls(&mut self) -> Vec<Fall> {
        std::mem::take(&mut self.falls).into()
    }

    /// The trees as the side a frame is seen by last saw them.
    #[must_use]
    pub fn forest(&self, frame: &WorldFrame<'_>, terrain: &TerrainGrid) -> Forest {
        if self.map != Some(frame.map_id()) {
            return Forest::default();
        }
        let felled = frame.felled_trees().iter();
        let mut felled: Vec<_> = felled
            .filter_map(|&tree| *self.spots.get(tree as usize)?)
            .collect();
        felled.sort_unstable();
        let planted = frame.planted_trees().iter();
        Forest {
            felled,
            planted: planted.map(|t| planted_tree(t.pos, terrain)).collect(),
        }
    }
}

fn whole(at: Vec2) -> [i32; 2] {
    [at.x.to_int(), at.y.to_int()]
}

fn nearest(places: &BTreeMap<[i32; 2], TreeSpot>, [x, y]: [i32; 2]) -> Option<TreeSpot> {
    let near = -PLACE_TOLERANCE..=PLACE_TOLERANCE;
    let around = near
        .clone()
        .flat_map(|dx| near.clone().map(move |dy| [dx, dy]));
    let mut around: Vec<_> = around.collect();
    around.sort_by_key(|[dx, dy]| dx.abs() + dy.abs());
    let mut found = around.iter().map(|[dx, dy]| places.get(&[x + dx, y + dy]));
    found.find_map(Option::<&TreeSpot>::copied)
}

/// The game turns each at random. Ours is turned by its place, so that every frame agrees.
fn planted_tree(at: Vec2, terrain: &TerrainGrid) -> StaticPropInstance {
    let [x, y] = whole(at);
    // Two large primes scatter neighbours all around.
    let mixed = (x as u32).wrapping_mul(2_654_435_761) ^ (y as u32).wrapping_mul(2_246_822_519);
    let half_turn = (mixed >> 16) as f32 / 65536.0 * std::f32::consts::PI;
    StaticPropInstance {
        origin_q16: [at.x.raw, at.y.raw, terrain.height_at(at).raw],
        rotation: [0.0, 0.0, libm::sinf(half_turn), libm::cosf(half_turn)],
        scale: 1.0,
        radius: PLANTED_TREE_REACH,
        tint: [1.0; 4],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::Fixed;

    #[test]
    fn a_tree_is_found_a_unit_off_its_place_and_no_farther() {
        let spot = TreeSpot { group: 2, tree: 7 };
        let places = BTreeMap::from([([100, 200], spot)]);
        assert_eq!(nearest(&places, [100, 200]), Some(spot));
        assert_eq!(nearest(&places, [101, 199]), Some(spot));
        assert_eq!(nearest(&places, [102, 200]), None);
    }

    #[test]
    fn of_more_falls_than_are_kept_the_last_ones_are() {
        let fall = |second: i64| Fall {
            at: Vec2::ZERO,
            when: GameTime::from_micros(second * 1_000_000),
            system: String::new(),
            skin: 0,
            rotation: [0.0, 0.0, 0.0, 1.0],
        };
        let mut trees = Trees::default();
        (0..100).for_each(|second| trees.keep(fall(second)));
        assert_eq!(trees.take_falls(), (36..100).map(fall).collect::<Vec<_>>());
        assert_eq!(trees.take_falls(), []);
    }

    #[test]
    fn a_planted_tree_stands_on_the_ground_and_never_turns() {
        let ground = TerrainGrid::flat(Fixed::from_int(256));
        let tree = planted_tree(Vec2::from_ints(64, -128), &ground);
        assert_eq!(tree.origin_q16, [64 << 16, -128 * 65536, 256 << 16]);
        assert_eq!(tree, planted_tree(Vec2::from_ints(64, -128), &ground));
    }
}
