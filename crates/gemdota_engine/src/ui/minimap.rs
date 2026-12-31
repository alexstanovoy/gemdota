//! What marks the units, camps and runes on the minimap: icons of the game's own sheet, chosen and
//! sized by the unit's script.
use crate::api::WorldFrame;
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use dotaoss_core::{RuneSpot, RuneSpotKind};
use dotaoss_proto::{
    Fixed, ObjectiveKind, PlayerView, RuneKind, RuneView, SlotId, Team, UnitKind, UnitView, Vec2,
    WorldView,
};
use gemdota_assets::{
    UnitCombatMeta,
    constants::{
        HOME_SHOPKEEPERS, MINIMAP_BOSS_RGBA, MINIMAP_DIRE_RGBA, MINIMAP_FRIEND_COLORBLIND_RGBA,
        MINIMAP_ICON_SPAN, MINIMAP_NEUTRAL_RGBA, MINIMAP_POWER_RUNE_SCALE, MINIMAP_RADIANT_RGBA,
        MINIMAP_RUNE_REACH, MINIMAP_SIZES, PLAYER_RGBA,
    },
};
use gemdota_ui::{Image, Ratio, hud};

/// The icons of the sheet by name, and the scripts that choose among them.
#[derive(Clone, Debug, Default)]
pub struct MinimapIcons {
    pub icons: BTreeMap<String, Image>,
    pub units: BTreeMap<String, UnitCombatMeta>,
    /// What is laid over the part of the map that the camera shows.
    pub camera: Option<Image>,
}

/// What stands for a hero: the choices of `dota_minimap_primary_option`, and of
/// `dota_minimap_secondary_option` while Alt is held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeroMark {
    FaceWithArrow,
    #[default]
    ArrowOfPlayer,
    ArrowOfTeam,
    Face,
}

/// How heroes are marked on the minimap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeroMarks {
    pub usual: HeroMark,
    /// While Alt is held.
    pub alternate: HeroMark,
    /// How large they are, as `dota_minimap_hero_size` counts it.
    pub size: i32,
}

/// A hero in sight, for its mark.
pub(super) struct ShownHero<'a> {
    pub unit: &'a UnitView,
    /// Its place among the ten players.
    pub place: usize,
    pub is_own: bool,
    pub face: Option<Image>,
}

/// The place of a seat among the ten player colours of a match: those of Radiant come first.
/// Extra heroes beyond five on a side wrap within their own team's five colours so they remain
/// visible on the minimap and never collide with the opposite team's palette.
pub(super) fn place_of(players: &[PlayerView], seat: SlotId) -> Option<usize> {
    let team = players.iter().find(|player| player.slot == seat)?.team;
    let half = PLAYER_RGBA.len() / 2;
    let first = match team {
        Team::Radiant => 0,
        Team::Dire => half,
        Team::Neutral | Team::Demo => return None,
    };
    let mut side = players.iter().filter(|player| player.team == team);
    let pos = side.position(|player| player.slot == seat)?;
    Some(first + pos % half)
}

/// The size of a rune of power, and of what is marked with one.
const POWER_RUNE_SIZE: i32 =
    MINIMAP_SIZES.rune * MINIMAP_POWER_RUNE_SCALE.0 / MINIMAP_POWER_RUNE_SCALE.1;

/// The icon and the size of what no script gives one to.
const fn of_kind(kind: UnitKind) -> Option<(&'static str, i32)> {
    Some(match kind {
        UnitKind::CreepSiege => ("minimap_siege", MINIMAP_SIZES.unit),
        UnitKind::CreepMelee
        | UnitKind::CreepFlagbearer
        | UnitKind::CreepRanged
        | UnitKind::CreepNeutral
        | UnitKind::CreepHero
        | UnitKind::Summon => ("minimap_creep", MINIMAP_SIZES.unit),
        UnitKind::Roshan => ("minimap_roshancamp", MINIMAP_SIZES.roshan),
        UnitKind::Tormentor => ("minimap_tormentor", MINIMAP_SIZES.tormentor),
        UnitKind::Watcher => ("minimap_watcher", MINIMAP_SIZES.watcher),
        UnitKind::Shrine => (OF_WISDOM, POWER_RUNE_SIZE),
        _ => return None,
    })
}

/// What a Shrine of Wisdom is marked with.
pub(super) const OF_WISDOM: &str = "minimap_rune_xp";

pub(super) const fn of_rune(kind: RuneKind) -> &'static str {
    match kind {
        RuneKind::Haste => "minimap_rune_haste",
        RuneKind::AmplifyDamage => "minimap_rune_dd",
        RuneKind::Regeneration => "minimap_rune_regen",
        RuneKind::Invisibility => "minimap_rune_invis",
        RuneKind::Illusion => "minimap_rune_illusion",
        RuneKind::Arcane => "minimap_rune_arcane",
        RuneKind::Shield => "minimap_rune_shield",
        RuneKind::Bounty => "minimap_rune_bounty",
        RuneKind::Water => "minimap_rune_water",
    }
}

impl MinimapIcons {
    pub fn script(&self, unit: &UnitView) -> Option<&UnitCombatMeta> {
        self.units.get(unit.template?.key()?)
    }

    /// An icon of the size `size` in the units of the scripts.
    fn marker(
        &self,
        name: &str,
        size: i32,
        center: [Ratio; 2],
        tint: [u8; 4],
    ) -> Option<hud::Marker> {
        let image = self.icons.get(name)?.clone();
        Some(hud::Marker {
            center,
            image,
            tint,
            width: Ratio::fraction(size.max(0).unsigned_abs(), MINIMAP_ICON_SPAN.unsigned_abs()),
            turn: 0,
            action: None,
        })
    }

    /// The marks of a hero, back to front. The ring of an arrow is the player's own, white around
    /// the colour, or all of a colour.
    pub(super) fn hero(
        &self,
        hero: ShownHero<'_>,
        viewer: Viewer,
        (mark, size): (HeroMark, i32),
        center: [Ratio; 2],
    ) -> Vec<hud::Marker> {
        let (more, less) = MINIMAP_SIZES.hero_ring;
        let ring_size = size.saturating_mul(more) / less;
        let arrow = |name: &str, size, tint| {
            let marker = self.marker(name, size, center, tint)?;
            let turn = hero.unit.facing.brads;
            Some(hud::Marker { turn, ..marker })
        };
        let ring = |tint| {
            if hero.is_own {
                let light = arrow(
                    "minimap_herocircle_self_highlight",
                    ring_size,
                    MINIMAP_NEUTRAL_RGBA,
                );
                [arrow("minimap_herocircle_self", ring_size, tint), light]
            } else if viewer.is_foe(hero.unit.team) {
                [arrow("minimap_enemyicon", ring_size, tint), None]
            } else {
                [arrow("minimap_herocircle", ring_size, tint), None]
            }
        };
        let face = || {
            Some(hud::Marker {
                center,
                image: hero.face.clone()?,
                tint: MINIMAP_NEUTRAL_RGBA,
                width: Ratio::fraction(
                    size.max(0).unsigned_abs(),
                    MINIMAP_ICON_SPAN.unsigned_abs(),
                ),
                turn: 0,
                action: None,
            })
        };
        let marks = match mark {
            HeroMark::ArrowOfPlayer => ring(PLAYER_RGBA[hero.place]),
            HeroMark::ArrowOfTeam => ring(viewer.side(hero.unit.team)),
            HeroMark::Face => [face(), None],
            HeroMark::FaceWithArrow => {
                // The arrow is an arc at the edge of a picture twice as wide.
                let tint = viewer.side(hero.unit.team);
                let arc = arrow("minimap_heroicon_arrow_large", size.saturating_mul(2), tint);
                [arc, face()]
            }
        };
        marks.into_iter().flatten().collect()
    }

    fn unit(
        &self,
        unit: &UnitView,
        viewer: Viewer,
        center: [Ratio; 2],
        is_dark: impl Fn([Ratio; 2]) -> bool,
    ) -> Option<hud::Marker> {
        let script = self.script(unit);
        let own = script.and_then(|script| {
            let icon = script.minimap_icon.as_deref()?;
            let plain = if unit.kind == UnitKind::Barracks {
                MINIMAP_SIZES.barracks
            } else {
                MINIMAP_SIZES.unit
            };
            let size = script.minimap_icon_size.map_or(plain, i32::from);
            self.icons.contains_key(icon).then_some((icon, size))
        });
        let (icon, size) = own.or_else(|| match unit.kind {
            UnitKind::Courier => Some(self.courier(unit, viewer)),
            kind => of_kind(kind),
        })?;
        let tint = match unit.kind {
            // Its picture has colours of its own.
            UnitKind::Courier | UnitKind::Shrine => MINIMAP_NEUTRAL_RGBA,
            UnitKind::Roshan | UnitKind::Tormentor => MINIMAP_BOSS_RGBA[0],
            UnitKind::Watcher if is_dark(center) => dim(),
            _ => viewer.side(unit.team),
        };
        self.marker(icon, size, center, tint)
    }

    fn courier(&self, unit: &UnitView, viewer: Viewer) -> (&'static str, i32) {
        let is_foe = viewer.is_foe(unit.team);
        let flies = unit.level >= dotaoss_core::rules::COURIER_FLYING_LEVEL;
        let (icon, of_foe, size) = if flies {
            let size = MINIMAP_SIZES.flying_courier;
            (
                "minimap_courier_flying",
                "minimap_courier_dire_flying",
                size,
            )
        } else {
            let size = MINIMAP_SIZES.courier;
            ("minimap_courier", "minimap_courier_dire", size)
        };
        (if is_foe { of_foe } else { icon }, size)
    }

    /// All marks but those of heroes, back to front.
    pub(super) fn markers(
        &self,
        view: &WorldView,
        viewer: Viewer,
        map: &dotaoss_core::MapDef,
        (clock, expected, bosses): (i64, &[RuneSpot], &[UnseenBoss]),
        project: impl Fn(Vec2) -> Option<[Ratio; 2]>,
        is_dark: impl Fn([Ratio; 2]) -> bool,
    ) -> Vec<hud::Marker> {
        let shop = |name, size, at| {
            let center = project(at)?;
            let tint = if is_dark(center) {
                dim()
            } else {
                MINIMAP_NEUTRAL_RGBA
            };
            self.marker(name, size, center, tint)
        };
        let secret = map.secret_shops.iter();
        let secret =
            secret.filter_map(|at| shop("minimap_secretshop", MINIMAP_SIZES.secret_shop, at.pos));
        let home = home_shops(map).into_iter().flatten();
        let home = home.filter_map(|at| shop("minimap_shop", MINIMAP_SIZES.home_shop, at));
        let bosses = bosses.iter().filter_map(|&(kind, at, tint)| {
            let (name, size) = of_kind(kind)?;
            self.marker(name, size, project(at)?, tint)
        });
        let shops = home.chain(secret);
        let known = view.runes.iter().filter_map(|rune| {
            let is_power = !matches!(rune.kind, RuneKind::Bounty | RuneKind::Water);
            let size = if is_power {
                POWER_RUNE_SIZE
            } else {
                MINIMAP_SIZES.rune
            };
            self.marker(
                of_rune(rune.kind),
                size,
                project(rune.pos)?,
                MINIMAP_NEUTRAL_RGBA,
            )
        });
        let expected = expected.iter().filter_map(|spot| {
            let (name, size) = match spot.kind {
                RuneSpotKind::River => ("minimap_rune_unknown", POWER_RUNE_SIZE),
                RuneSpotKind::Jungle(_) => ("minimap_rune_bounty", MINIMAP_SIZES.rune),
            };
            self.marker(name, size, project(spot.at)?, MINIMAP_NEUTRAL_RGBA)
        });
        let runes = expected.chain(known);
        let is_shown =
            |unit: &&UnitView| (unit.hp > 0 || unit.max_hp <= 0) && is_marked(unit, clock);
        let mut units: Vec<&UnitView> = view.units.iter().filter(is_shown).collect();
        units.sort_by_key(|unit| (layer(unit.kind), unit.id));
        let units = units
            .into_iter()
            .filter_map(|unit| self.unit(unit, viewer, project(unit.pos)?, &is_dark));
        shops.chain(runes).chain(bosses).chain(units).collect()
    }
}

/// Creeps in their camps are never marked, seen or not. A Shrine of Wisdom is while it holds
/// something, and out of sight as soon as it may.
fn is_marked(unit: &UnitView, clock: i64) -> bool {
    match unit.kind {
        UnitKind::CreepNeutral => unit.team != Team::Neutral,
        UnitKind::Shrine => unit.objective_ready.map_or(
            clock >= i64::from(dotaoss_core::SHRINE_FIRST_AFTER_HORN),
            |ready| ready.radiant || ready.dire,
        ),
        _ => true,
    }
}

/// Where the player has seen that no rune is left, and in which round of runes. In the fog every
/// other spot is marked with the rune that is due there.
#[derive(Debug, Default)]
pub(super) struct RuneMemory {
    empty: Vec<Option<i64>>,
}

impl RuneMemory {
    /// Takes in what is seen at `clock`, if the fog tells it yet, in ticks since the horn, and tells
    /// the spots where a rune may be.
    pub(super) fn expected(
        &mut self,
        spots: &[RuneSpot],
        runes: &[RuneView],
        clock: i64,
        is_seen: impl Fn(Vec2) -> Option<bool>,
    ) -> Vec<RuneSpot> {
        self.empty.resize(spots.len(), None);
        let known = |spot: &RuneSpot| {
            let near = i64::from(MINIMAP_RUNE_REACH) << Fixed::FRAC_BITS;
            let is_near = |rune: &RuneView| rune.pos.distance_squared(spot.at) <= near * near;
            runes.iter().any(is_near)
        };
        let mut expected = Vec::new();
        for (spot, empty) in spots.iter().zip(&mut self.empty) {
            let cadence = match spot.kind {
                RuneSpotKind::River => dotaoss_core::WATER_RUNES,
                RuneSpotKind::Jungle(_) => dotaoss_core::BOUNTY_RUNES,
            };
            let round = clock.div_euclid(i64::from(cadence.period));
            match is_seen(spot.at) {
                _ if known(spot) => *empty = None,
                None => {}
                Some(true) => *empty = Some(round),
                Some(false) if clock >= 0 && *empty != Some(round) => {
                    *empty = None;
                    expected.push(*spot);
                }
                Some(false) => {}
            }
        }
        expected
    }
}

/// Where the home shop by each fountain is marked: at its keeper or, on a map whose keepers are not
/// known, in its middle.
fn home_shops(map: &dotaoss_core::MapDef) -> [Option<Vec2>; 2] {
    if map.id == dotaoss_proto::MapId::DOTA {
        return HOME_SHOPKEEPERS.map(|[x, y]| Some(Vec2::from_ints(x, y)));
    }
    let [radiant, dire] = map.fountains;
    [(radiant, dire), (dire, radiant)].map(|(own, other)| {
        let corners = map.home_shops.iter().flat_map(|zone| zone.corners);
        let is_own = |at: &&Vec2| at.distance_squared(own) < at.distance_squared(other);
        let corners: Vec<&Vec2> = corners.filter(is_own).collect();
        let count = i64::try_from(corners.len())
            .ok()
            .filter(|count| *count > 0)?;
        let middle = |side: fn(&Vec2) -> i32| {
            let sum: i64 = corners.iter().map(|at| i64::from(side(at))).sum();
            Fixed {
                raw: (sum / count) as i32,
            }
        };
        Some(Vec2 {
            x: middle(|at| at.x.raw),
            y: middle(|at| at.y.raw),
        })
    })
}

/// A boss that nobody sees: which it is, its place, and the colour of its mark.
pub(crate) type UnseenBoss = (UnitKind, Vec2, [u8; 4]);

/// Roshan and the Tormentor where they are while nobody sees them, unless they are known to be gone.
/// The Tormentor is marked at its place before it has come, too, in a colour of its own.
pub(crate) fn unseen_bosses(frame: &WorldFrame<'_>) -> Vec<UnseenBoss> {
    let map = dotaoss_core::map_of(frame.map_id());
    let known = super::controls::compute_boss_timers(frame);
    let schedule = dotaoss_core::rules::Schedule::of(frame.pregame_ticks());
    let is_unseen = |kind| {
        let mut units = frame.shop_view().units.iter();
        !units.any(|unit| unit.kind == kind && unit.hp > 0)
    };
    let roshan = known
        .roshan
        .filter(|timer| timer.status == hud::RoshanStatus::Alive);
    let lair = map
        .lairs
        .iter()
        .find(|lair| lair.objective == ObjectiveKind::Roshan);
    let roshan = roshan
        .and(lair)
        .map(|lair| lair.home_at(frame.day_tick(), schedule));
    let tormentor = known.tormentor;
    let tormentor = tormentor.filter(|timer| timer.status != hud::TormentorStatus::Respawning);
    let [there, due] = MINIMAP_BOSS_RGBA;
    let is_due = tormentor.is_some_and(|timer| timer.status == hud::TormentorStatus::NotSpawned);
    let tint = if is_due { due } else { there };
    let night = dotaoss_core::time_of_day(frame.day_tick(), schedule).night;
    let tormentor = tormentor.and(map.tormentor_chasms);
    let tormentor = tormentor.map(|chasms| chasms[usize::from(night)]);
    let bosses = [
        (UnitKind::Roshan, roshan, there),
        (UnitKind::Tormentor, tormentor, tint),
    ];
    let bosses = bosses.into_iter().filter(|&(kind, ..)| is_unseen(kind));
    bosses
        .filter_map(|(kind, at, tint)| Some((kind, at?, tint)))
        .collect()
}

/// The white of what is out of sight, half as bright.
fn dim() -> [u8; 4] {
    let [red, green, blue, cover] = MINIMAP_NEUTRAL_RGBA;
    [red / 2, green / 2, blue / 2, cover]
}

/// What lies over what: what moves is above what stands, and a tower above the barracks behind it.
const fn layer(kind: UnitKind) -> u8 {
    match kind {
        UnitKind::Courier => 4,
        UnitKind::Roshan | UnitKind::Tormentor | UnitKind::Ward | UnitKind::WardSentry => 3,
        UnitKind::CreepMelee
        | UnitKind::CreepFlagbearer
        | UnitKind::CreepRanged
        | UnitKind::CreepSiege
        | UnitKind::CreepNeutral
        | UnitKind::CreepHero
        | UnitKind::Summon => 2,
        UnitKind::Barracks => 0,
        _ => 1,
    }
}

/// Who looks at the map.
#[derive(Clone, Copy)]
pub(super) struct Viewer {
    pub team: Option<Team>,
    /// Whether friends have a colour that green and red are not needed for.
    pub is_colorblind: bool,
}

impl Viewer {
    /// The colour of a side. Without a side of one's own Radiant is the friend.
    fn side(self, team: Team) -> [u8; 4] {
        match team {
            Team::Neutral | Team::Demo => MINIMAP_NEUTRAL_RGBA,
            _ if self.is_foe(team) => MINIMAP_DIRE_RGBA,
            _ if self.is_colorblind => MINIMAP_FRIEND_COLORBLIND_RGBA,
            _ => MINIMAP_RADIANT_RGBA,
        }
    }

    fn is_foe(self, team: Team) -> bool {
        let is_of_side = !matches!(team, Team::Neutral | Team::Demo);
        is_of_side && team != self.team.unwrap_or(Team::Radiant)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spot that was seen empty stays without a mark until the next rune may have come there.
    #[test]
    fn a_rune_is_expected_in_the_fog_until_its_spot_is_seen_empty() {
        let spot = |kind| RuneSpot {
            at: Vec2::from_ints(100, 100),
            kind,
        };
        let spots = [spot(RuneSpotKind::Jungle(Team::Radiant))];
        let round = i64::from(dotaoss_core::BOUNTY_RUNES.period);
        let mut memory = RuneMemory::default();
        let mut told = |clock, seen| memory.expected(&spots, &[], clock, |_| Some(seen)).len();
        assert_eq!(told(-1, false), 0, "before the horn");
        assert_eq!(told(10, false), 1, "in the fog");
        assert_eq!(told(20, true), 0, "seen empty");
        assert_eq!(told(round - 1, false), 0, "in the fog again");
        assert_eq!(told(round, false), 1, "the next may be there");
        assert_eq!(told(10, false), 1, "a recording went back");
    }

    #[test]
    fn hero_arrows_distinguish_allies_enemies_and_own_hero_hollow_marker() {
        use alloc::vec;
        use dotaoss_proto::{ActivityView, Angle, Attributes, EntityId, GameSpan, StatusFlags};
        use gemdota_ui::TextureId;

        let icon = |id| Image::loaded(TextureId::new(id).unwrap(), [64, 64]).unwrap();
        let ally_img = icon(1);
        let enemy_img = icon(2);
        let self_img = icon(3);
        let self_hi_img = icon(4);
        let marks = MinimapIcons {
            icons: BTreeMap::from([
                ("minimap_herocircle".into(), ally_img.clone()),
                ("minimap_enemyicon".into(), enemy_img.clone()),
                ("minimap_herocircle_self".into(), self_img.clone()),
                (
                    "minimap_herocircle_self_highlight".into(),
                    self_hi_img.clone(),
                ),
            ]),
            ..MinimapIcons::default()
        };
        let hero_unit = |id, team| UnitView {
            id: EntityId::new(id, 0),
            kind: UnitKind::Hero,
            team,
            pos: Vec2::ZERO,
            facing: Angle::default(),
            hp: 600,
            max_hp: 600,
            mana: 200,
            max_mana: 200,
            move_speed: Fixed::from_int(300),
            attack_damage: 50,
            attack_range: Fixed::from_int(150),
            attack_time: GameSpan::ZERO,
            attack_point: GameSpan::ZERO,
            attack_speed: Fixed::from_int(100),
            armor: Fixed::ZERO,
            magic_resist: Fixed::ZERO,
            collision: Fixed::ZERO,
            bound: Fixed::ZERO,
            statuses: StatusFlags::default(),
            attributes: Attributes::all(20),
            primary: None,
            hero: Some(dotaoss_proto::HeroId::AXE),
            owner: None,
            level: 1,
            abilities: Vec::new(),
            items: Vec::new(),
            effects: Vec::new(),
            attack_damage_min: 50,
            attack_damage_max: 50,
            hp_regen: Fixed::ZERO,
            mana_regen: Fixed::ZERO,
            town_portal: None,
            neutral_creep: None,
            status_resist: Fixed::ZERO,
            evasion: Fixed::ZERO,
            seen_by: None,
            hit_health: None,
            vision_grant: None,
            gathering: None,
            lit_for: None,
            forced: None,
            creep_tier: None,
            action: None,
            neutral: None,
            is_illusion: false,
            barriers: Vec::new(),
            activity: ActivityView::default(),
            summoned_by: None,
            host: None,
            template: None,
            objective_ready: None,
            look: 0,
            upgrades: dotaoss_proto::UnitUpgrades::default(),
            own: None,
        };
        let radiant = hero_unit(1, Team::Radiant);
        let dire = hero_unit(2, Team::Dire);
        let center = [Ratio::ZERO, Ratio::ZERO];
        let imgs = |unit: &UnitView, viewer: Viewer, is_own: bool| -> Vec<Image> {
            marks
                .hero(
                    ShownHero {
                        unit,
                        place: if unit.team == Team::Radiant { 0 } else { 5 },
                        is_own,
                        face: None,
                    },
                    viewer,
                    (HeroMark::ArrowOfPlayer, 600),
                    center,
                )
                .into_iter()
                .map(|m| m.image)
                .collect()
        };
        let spectator = Viewer {
            team: None,
            is_colorblind: false,
        };
        assert_eq!(imgs(&radiant, spectator, false), vec![ally_img.clone()]);
        assert_eq!(imgs(&dire, spectator, false), vec![enemy_img.clone()]);

        let rad_viewer = Viewer {
            team: Some(Team::Radiant),
            is_colorblind: false,
        };
        assert_eq!(
            imgs(&radiant, rad_viewer, true),
            vec![self_img.clone(), self_hi_img.clone()]
        );
        assert_eq!(imgs(&radiant, rad_viewer, false), vec![ally_img.clone()]);
        assert_eq!(imgs(&dire, rad_viewer, false), vec![enemy_img.clone()]);

        // Dire player swaps ally/enemy arrow shapes.
        let dire_viewer = Viewer {
            team: Some(Team::Dire),
            is_colorblind: false,
        };
        assert_eq!(imgs(&dire, dire_viewer, true), vec![self_img, self_hi_img]);
        assert_eq!(imgs(&dire, dire_viewer, false), vec![ally_img]);
        assert_eq!(imgs(&radiant, dire_viewer, false), vec![enemy_img]);
    }
}
