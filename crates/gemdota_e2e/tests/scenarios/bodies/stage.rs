//! A shared match stage over [`Screen`] at sixty frames a second with music muted, used by world,
//! body, creep, item, and effect scenarios.
use super::super::{
    Permit, gpu_permit,
    screen::{Screen, at},
};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Cheat, CheatHealthPct, CheatHitDamage, CheatHp, CheatManaPct,
    CheatVitals, DamageKind, DemoUnit, EntityId, HeroId, ItemId, ItemSlot, NeutralId, SlotId,
    Target, Team, UnitView, Vec2, WorldView,
};
use gemdota_assets::{Link, Model};
use gemdota_audio::{Decision, DeviceReader, SAMPLE_RATE, Source};
use gemdota_client::{
    AudioGains,
    audio::{Sounded, Unheard},
};
use gemdota_engine::api::{Action, Input, Perspective, Phase};
use gemdota_feed::{LocalConfig, Match};
use gemdota_particles::{CpuParticleSim, GameTime, SystemInstance, bridge::SystemDefinition};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect, resolve_dota_dir};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, OnceLock},
};

pub(in super::super) const VIEW: [u32; 2] = [1920, 1080];
pub(in super::super) type EvaluatedParticles = (String, Vec<[f32; 3]>, Vec<f32>);

/// The pack of all heroes, units, and both maps.
pub(in super::super) fn roster_pack() -> &'static Path {
    static ROSTER: OnceLock<gemdota_cooker::pack_cache::Roster> = OnceLock::new();
    let roster = ROSTER.get_or_init(|| {
        gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("the pack of all heroes")
    });
    &roster.directory
}

fn system_is_whole(system: &SystemDefinition) -> bool {
    system.unsupported == 0
        && system.unbound_renderers == 0
        && system
            .children
            .iter()
            .all(|child| system_is_whole(&child.definition))
}

struct Ear {
    device: DeviceReader,
    block: Vec<f32>,
    heard: Vec<(u32, Sounded)>,
    unheard: Vec<(u32, Unheard)>,
    peak: f32,
}

/// What was seen on the screen over a stretch of match ticks.
#[derive(Default)]
pub(in super::super) struct Film {
    pub max_drawn: BTreeMap<String, u32>,
    pub max_whole: BTreeMap<String, u32>,
    pub max_part: BTreeMap<String, u32>,
    pub max_copies: BTreeMap<String, usize>,
    pub live_roots: BTreeSet<String>,
    pub child_drawn: BTreeMap<String, BTreeSet<String>>,
    pub child_drawn_whole: BTreeMap<String, BTreeSet<String>>,
    pub points: BTreeMap<String, Vec<[[f32; 3]; 5]>>,
    pub sequences: BTreeMap<EntityId, BTreeSet<String>>,
    pub gestures: BTreeMap<EntityId, BTreeSet<String>>,
    pub overlay_sequences: BTreeMap<EntityId, BTreeSet<String>>,
}

impl Film {
    pub fn drawn(&self, part: &str) -> u32 {
        self.max_drawn
            .iter()
            .filter(|(root, _)| root.contains(part))
            .map(|(_, count)| *count)
            .max()
            .unwrap_or(0)
    }

    pub fn drawn_whole(&self, part: &str) -> u32 {
        self.max_whole
            .iter()
            .filter(|(root, _)| root.contains(part))
            .map(|(_, count)| *count)
            .max()
            .unwrap_or(0)
    }

    /// Maximum single-frame draw count of any root or child system whose path contains `part`.
    pub fn drawn_part(&self, part: &str) -> u32 {
        self.max_part
            .iter()
            .filter(|(system, _)| system.contains(part))
            .map(|(_, count)| *count)
            .max()
            .unwrap_or(0)
    }

    pub fn copies(&self, part: &str) -> usize {
        self.max_copies
            .iter()
            .filter(|(root, _)| root.contains(part))
            .map(|(_, count)| *count)
            .max()
            .unwrap_or(0)
    }

    pub fn saw(&self, part: &str) -> bool {
        self.drawn(part) > 0
    }

    /// Whether an effect root matching `part` was live at any recorded frame, including zero-particle
    /// status coats.
    pub fn was_live(&self, part: &str) -> bool {
        self.live_roots.iter().any(|root| root.contains(part))
    }

    /// Whether any drawn root or child system has `part` in its path.
    pub fn saw_any_part(&self, part: &str) -> bool {
        self.saw(part)
            || self
                .child_drawn
                .values()
                .any(|children| children.iter().any(|child| child.contains(part)))
    }

    /// Whether any drawn root or child system matching `part` belongs to a tree drawn whole.
    pub fn saw_any_part_whole(&self, part: &str) -> bool {
        self.drawn_whole(part) > 0
            || self
                .child_drawn_whole
                .values()
                .any(|children| children.iter().any(|child| child.contains(part)))
    }

    /// Whether a child system matching `child_part` drew particles inside a whole root tree
    /// matching `root_part`.
    pub fn saw_child_whole(&self, root_part: &str, child_part: &str) -> bool {
        self.child_drawn_whole
            .iter()
            .filter(|(root, _)| root.contains(root_part))
            .any(|(_, children)| children.iter().any(|child| child.contains(child_part)))
    }

    pub fn played(&self, unit: EntityId, part: &str) -> bool {
        self.sequences
            .get(&unit)
            .is_some_and(|seqs| seqs.iter().any(|name| name.contains(part)))
    }

    pub fn sequences_of(&self, unit: EntityId) -> BTreeSet<String> {
        self.sequences.get(&unit).cloned().unwrap_or_default()
    }

    pub fn gestures_of(&self, unit: EntityId) -> BTreeSet<String> {
        self.gestures.get(&unit).cloned().unwrap_or_default()
    }

    /// Overlay animator slot sequences (`Slot::Overlay`, excluding `Slot::Base` and distinct from
    /// `cast.gesture(unit)`).
    pub fn overlays_of(&self, unit: EntityId) -> BTreeSet<String> {
        self.overlay_sequences
            .get(&unit)
            .cloned()
            .unwrap_or_default()
    }

    pub fn points_of(&self, part: &str) -> Vec<[[f32; 3]; 5]> {
        self.points
            .iter()
            .filter(|(root, _)| root.contains(part))
            .flat_map(|(_, pts)| pts.iter().copied())
            .collect()
    }
}

/// A real match or Hero Demo driven through [`Screen`] at sixty frames a second with music muted.
pub(in super::super) struct Stage {
    pub screen: Screen,
    pub foe: Option<EntityId>,
    ear: Ear,
    _gpu: Permit,
}

impl Stage {
    /// Any session on a headless GPU target of `size`, with music muted and stereo audio attached.
    pub fn of_session(session: Match, size: [u32; 2]) -> Self {
        let pack = roster_pack();
        let gpu = gpu_permit();
        let mut screen = Screen::of(session, pack, size);
        let client = screen.presenter.client_mut();
        let gains = AudioGains {
            music: 0,
            ..client.audio_gains()
        };
        client.set_audio_gains(gains);
        let device = screen
            .presenter
            .supervisor_mut()
            .attach(SAMPLE_RATE, 2)
            .expect("attach a stereo device");
        let ear = Ear {
            device,
            block: vec![0.0; 2 * SAMPLE_RATE as usize / 60],
            heard: Vec::new(),
            unheard: Vec::new(),
            peak: 0.0,
        };
        Self {
            screen,
            foe: None,
            ear,
            _gpu: gpu,
        }
    }

    /// Opens a `.drp` recording from `perspective` at `size`, settles its opening ticks, and
    /// clears audio history.
    pub fn from_recording(bytes: Vec<u8>, perspective: Perspective, size: [u32; 2]) -> Self {
        let session = Match::recording(bytes, at(0), perspective).expect("open recording");
        let mut stage = Self::of_session(session, size);
        stage.ticks(10);
        stage.forget();
        stage
    }

    /// A hero in the Hero Demo with creeps off and default starting levels.
    pub fn demo(hero: HeroId) -> Self {
        let mut stage = Self::of_session(Match::network(), VIEW);
        stage.screen.play_demo(hero);
        stage.cheat(Cheat::CreepSpawning { on: false });
        stage.ticks(6);
        stage.forget();
        stage
    }

    /// A hero alone at max level, max abilities, and WTF mode on.
    pub fn alone(hero: HeroId) -> Self {
        let mut stage = Self::demo(hero);
        stage.cheat(Cheat::Levels { count: 29 });
        stage.ticks(2);
        stage.cheat(Cheat::MaxAbilities);
        stage.cheat(Cheat::Wtf { on: true });
        stage.ticks(5);
        stage.forget();
        stage
    }

    /// A maxed hero facing a maxed foe placed `away` from it.
    pub fn against(hero: HeroId, foe: HeroId, away: [i32; 2]) -> Self {
        let mut stage = Self::alone(hero);
        let foe_id = stage.summon(foe, true, away);
        stage.foe = Some(foe_id);
        stage.cheat(Cheat::LevelBots { count: 29 });
        stage.ticks(4);
        stage.select(foe_id);
        stage.order(Action::UnitCheat {
            cheat: Cheat::MaxAbilities,
            skip_own_hero: true,
        });
        let own = stage.own().id;
        stage.select(own);
        stage.ticks(60);
        stage.forget();
        stage
    }

    /// A hero in the Hero Demo launched on the full Dota map with creeps off and max abilities.
    pub fn on_map(hero: HeroId) -> Self {
        let mut stage = Self::of_session(Match::network(), VIEW);
        stage.ticks(5);
        let now = at(stage.screen.now);
        stage
            .screen
            .presenter
            .client_mut()
            .launch_demo_on(now, hero, dotaoss_core::DOTA_ID)
            .expect("launch demo on full map");
        for _ in 0..900 {
            stage.step_frame();
            if stage.screen.presenter.phase() == Phase::Playing {
                break;
            }
        }
        expect(
            stage.screen.presenter.phase(),
            Expected::contract("the full map demo starts", Phase::Playing),
        );
        stage.ticks(15);
        stage.cheat(Cheat::CreepSpawning { on: false });
        stage.cheat(Cheat::Levels { count: 29 });
        stage.ticks(2);
        stage.cheat(Cheat::MaxAbilities);
        stage.cheat(Cheat::Wtf { on: true });
        stage.ticks(8);
        stage.forget();
        stage
    }

    /// A hero in a local practice match with cheats enabled (needed for Tormentor and full-match
    /// objectives).
    pub fn in_practice(hero: HeroId) -> Self {
        let cfg = LocalConfig {
            has_cheats: true,
            ..LocalConfig::practice(hero, "player")
        };
        let session = Match::local(cfg, at(0)).expect("local practice match");
        let mut stage = Self::of_session(session, VIEW);
        for _ in 0..900 {
            stage.step_frame();
            if stage.screen.presenter.phase() == Phase::Playing {
                break;
            }
        }
        expect(
            stage.screen.presenter.phase(),
            Expected::contract("the local practice match starts", Phase::Playing),
        );
        stage.ticks(15);
        stage.cheat(Cheat::CreepSpawning { on: false });
        stage.cheat(Cheat::Levels { count: 29 });
        stage.ticks(2);
        stage.cheat(Cheat::MaxAbilities);
        stage.cheat(Cheat::Wtf { on: true });
        stage.ticks(8);
        stage.forget();
        stage
    }

    /// Advances one 60-fps frame and reads audio output.
    pub fn step_frame(&mut self) {
        self.screen.settle();
        let tick = self.screen.tick();
        self.ear.device.fill(&mut self.ear.block);
        let loudest = self
            .ear
            .block
            .iter()
            .fold(0.0_f32, |peak, v| peak.max(v.abs()));
        self.ear.peak = self.ear.peak.max(loudest);
        let client = self.screen.presenter.client_mut();
        for sound in client.take_sounded() {
            self.ear.heard.push((tick, sound));
        }
        for missed in client.take_unheard() {
            self.ear.unheard.push((tick, missed));
        }
    }

    /// Advances `count` match ticks (two 60-fps frames per tick).
    pub fn ticks(&mut self, count: usize) {
        for _ in 0..2 * count {
            self.step_frame();
        }
    }

    /// Advances `count` match ticks while recording drawn effects, child draws, and unit sequences
    /// on every rendered frame.
    pub fn film_ticks(&mut self, count: usize) -> Film {
        let mut film = Film::default();
        self.record_ticks(count, &mut film);
        film
    }

    /// Advances `count` match ticks and merges what is drawn into `film`.
    pub fn record_ticks(&mut self, count: usize, film: &mut Film) {
        for _ in 0..2 * count {
            self.step_frame();
            self.record_frame(film);
        }
    }

    pub fn record_frame(&self, film: &mut Film) {
        let mut refused_roots: BTreeSet<String> = BTreeSet::new();
        for live in self.screen.presenter.client().live_effects() {
            let path = live.tree.definition.path.as_ref();
            film.live_roots.insert(path.to_owned());
            if !system_is_whole(&live.tree.definition) {
                refused_roots.insert(path.to_owned());
            }
        }
        let snapshots = self.screen.presenter.effect_snapshots();
        let mut frame_drawn: BTreeMap<String, u32> = BTreeMap::new();
        let mut frame_copies: BTreeMap<String, usize> = BTreeMap::new();
        for effect in &snapshots {
            let count: u32 = effect.draws.iter().map(|draw| draw.count).sum();
            if count > 0 {
                let whole = !refused_roots.contains(effect.root.as_str());
                *frame_drawn.entry(effect.root.clone()).or_insert(0) += count;
                *frame_copies.entry(effect.root.clone()).or_insert(0) += 1;
                film.points
                    .entry(effect.root.clone())
                    .or_default()
                    .push(effect.points);
                let children = film.child_drawn.entry(effect.root.clone()).or_default();
                let mut whole_children = whole.then(|| {
                    film.child_drawn_whole
                        .entry(effect.root.clone())
                        .or_default()
                });
                for draw in &effect.draws {
                    if draw.count > 0 {
                        children.insert(draw.system.clone());
                        if let Some(whole_children) = whole_children.as_deref_mut() {
                            whole_children.insert(draw.system.clone());
                        }
                        let most = film.max_part.entry(draw.system.clone()).or_insert(0);
                        *most = (*most).max(draw.count);
                    }
                }
            }
        }
        for (root, count) in frame_drawn {
            let entry = film.max_drawn.entry(root.clone()).or_insert(0);
            *entry = (*entry).max(count);
            if !refused_roots.contains(root.as_str()) {
                let whole = film.max_whole.entry(root).or_insert(0);
                *whole = (*whole).max(count);
            }
        }
        for (root, copies) in frame_copies {
            let entry = film.max_copies.entry(root).or_insert(0);
            *entry = (*entry).max(copies);
        }
        let client = self.screen.presenter.client();
        let cast = client.cast();
        let units = self.units();
        for unit in &units {
            if let Some(seq) = cast.sequence(unit.id) {
                film.sequences
                    .entry(unit.id)
                    .or_default()
                    .insert(seq.to_owned());
            }
            if let Some(gesture) = cast.gesture(unit.id) {
                film.gestures
                    .entry(unit.id)
                    .or_default()
                    .insert(gesture.to_owned());
            }
        }
        for actor in cast.animated_actors() {
            let key = actor.instance_key;
            let Some(unit) = units
                .iter()
                .find(|unit| unit.id.index() == key.slot && unit.id.generation() == key.generation)
            else {
                continue;
            };
            let entry = film.overlay_sequences.entry(unit.id).or_default();
            for slot in gemdota_anim::Slot::all() {
                if slot == gemdota_anim::Slot::Base {
                    continue;
                }
                if let Some(seq) = actor
                    .animator
                    .current(slot)
                    .and_then(|layer| actor.rig.graph.sequence(layer.sequence))
                {
                    entry.insert(seq.name.to_string());
                }
            }
        }
    }

    pub fn cheat(&mut self, cheat: Cheat) {
        self.screen.order(Action::Setup(cheat));
    }

    pub fn order(&mut self, action: Action) {
        self.screen.order(action);
    }

    pub fn select(&mut self, unit: EntityId) {
        let now = at(self.screen.now);
        let presenter = &mut self.screen.presenter;
        let seen = presenter.match_snapshot(now).frame;
        let stamp = seen.expect("a match is on").presented();
        presenter
            .input(now, Input::Select(stamp, unit))
            .expect("select a unit");
    }

    pub fn give(&mut self, item: &str) {
        let item = ItemId::from_key(item).expect("a stock item");
        self.cheat(Cheat::Item { item });
        self.ticks(8);
    }

    pub fn equip_neutral(&mut self, item: &str, tier: Option<u8>) {
        let id = ItemId::from_key(item).unwrap_or_else(|| panic!("a stock neutral item: {item}"));
        self.cheat(Cheat::EquipNeutral {
            tier: tier.map(|t| t.try_into().expect("a neutral tier")),
            artifact: Some(id),
            enchantment: None,
            curio_boost: false,
        });
        self.ticks(12);
    }

    pub fn drop_item(&mut self, item: &str) {
        let id = ItemId::from_key(item).expect("a stock item");
        let own = self.own();
        let index = own
            .items
            .iter()
            .position(|held| held.is_some_and(|held| held.id == id))
            .unwrap_or_else(|| panic!("an item to drop: {item}"));
        let slot = ItemSlot::new(index as u8).expect("valid item slot");
        self.order(Action::Put(slot, Target::Pos(own.pos)));
        self.ticks(12);
    }

    pub fn set_pools(&mut self, health_pct: u8, mana_pct: u8) {
        self.cheat(Cheat::SetPools {
            health: CheatHealthPct::new(health_pct).expect("health percent"),
            mana: CheatManaPct::new(mana_pct).expect("mana percent"),
        });
        self.ticks(4);
    }

    pub fn upgrade(&mut self, scepter: bool) {
        self.cheat(Cheat::ToggleUpgrade { scepter });
        self.ticks(5);
        self.cheat(Cheat::MaxAbilities);
        self.ticks(5);
    }

    pub fn summon(&mut self, hero: HeroId, enemy: bool, away: [i32; 2]) -> EntityId {
        let before: Vec<EntityId> = self.units().into_iter().map(|unit| unit.id).collect();
        let at_pos = self.spot(away);
        self.cheat(Cheat::CreateHero {
            hero,
            enemy,
            at: at_pos,
        });
        for _ in 0..30 {
            self.ticks(1);
            if let Some(unit) = self
                .units()
                .into_iter()
                .find(|unit| unit.hero == Some(hero) && !before.contains(&unit.id))
            {
                return unit.id;
            }
        }
        panic!("the summoned hero never came into view");
    }

    pub fn summon_unit(&mut self, key: &str, team: Team, away: [i32; 2]) -> EntityId {
        let before: Vec<EntityId> = self.units().into_iter().map(|unit| unit.id).collect();
        let index = dotaoss_core::NEUTRALS
            .iter()
            .position(|def| def.unit == key)
            .unwrap_or_else(|| panic!("a stock neutral unit: {key}"));
        let unit = DemoUnit::Neutral {
            id: NeutralId(u16::try_from(index).expect("neutral index fits u16")),
        };
        let at_pos = self.spot(away);
        self.cheat(Cheat::SpawnUnit {
            unit,
            team,
            at: at_pos,
        });
        for _ in 0..30 {
            self.ticks(1);
            if let Some(spawned) = self.units().into_iter().find(|seen| {
                seen.template.and_then(|id| id.key()) == Some(key) && !before.contains(&seen.id)
            }) {
                return spawned.id;
            }
        }
        panic!("the summoned unit {key} never came into view");
    }

    pub fn units(&self) -> Vec<UnitView> {
        let seen = self.screen.presenter.match_snapshot(at(self.screen.now));
        let frame = seen.frame.expect("a match is on");
        frame
            .units()
            .map(|unit| unit.observation().clone())
            .collect()
    }

    pub fn unit(&self, id: EntityId) -> UnitView {
        self.units()
            .into_iter()
            .find(|unit| unit.id == id)
            .expect("a unit in view")
    }

    pub fn own(&self) -> UnitView {
        let seen = self.screen.presenter.match_snapshot(at(self.screen.now));
        let frame = seen.frame.expect("a match is on");
        frame
            .hero(SlotId::of::<0>())
            .expect("the player's hero")
            .observation()
            .clone()
    }

    pub fn foe(&self) -> UnitView {
        self.unit(self.foe.expect("a foe"))
    }

    pub fn spot(&self, away: [i32; 2]) -> Vec2 {
        self.own().pos + Vec2::from_ints(away[0], away[1])
    }

    pub fn cast(&mut self, key: &str, target: Target) {
        let own = self.own().id;
        self.cast_by(own, key, target);
    }

    pub fn cast_by(&mut self, unit_id: EntityId, key: &str, target: Target) {
        let own_id = self.own().id;
        let actor = self.unit(unit_id);
        let action = if let Some(item) = ItemId::from_key(key) {
            let slot = if item == ItemId::TOWN_PORTAL_SCROLL {
                ItemSlot::TOWN_PORTAL
            } else if let Some(index) = actor
                .items
                .iter()
                .position(|held| held.is_some_and(|held| held.id == item))
            {
                ItemSlot::new(index as u8).expect("a valid item slot")
            } else if actor
                .neutral
                .is_some_and(|neutral| neutral.artifact == Some(item))
            {
                ItemSlot::NEUTRAL
            } else {
                panic!("an item that is held: {key}");
            };
            Action::Use(slot, target)
        } else {
            let ability = AbilityId::from_key(key).unwrap_or_else(|| panic!("stock ability {key}"));
            let index = actor
                .abilities
                .iter()
                .position(|held| held.id == ability)
                .unwrap_or_else(|| panic!("an ability that is known: {key}"));
            let slot = AbilitySlot::new(index as u8).expect("a valid ability slot");
            Action::Cast(slot, target)
        };
        if unit_id != own_id {
            self.select(unit_id);
        }
        self.order(action);
        if unit_id != own_id {
            self.select(own_id);
        }
    }

    pub fn focus(&mut self, pos: Vec2) {
        let now = at(self.screen.now);
        self.screen.presenter.focus_point(now, pos);
    }

    pub fn forget(&mut self) {
        let client = self.screen.presenter.client_mut();
        let _ = client.take_sounded();
        let _ = client.take_unheard();
        self.ear.heard.clear();
        self.ear.unheard.clear();
        self.ear.peak = 0.0;
    }

    pub fn tick(&self) -> u32 {
        self.screen.tick()
    }

    pub fn heard(&self, event: &str) -> usize {
        self.ear
            .heard
            .iter()
            .filter(|(_, sound)| sound.event == event)
            .count()
    }

    /// Whether `event` was started at a world point or following a unit within `max_dist` of `spot`.
    pub fn heard_near(&self, event: &str, spot: Vec2, max_dist: f32) -> bool {
        let [sx, sy] = [spot.x.to_f32(), spot.y.to_f32()];
        let units = self.units();
        self.ear
            .heard
            .iter()
            .filter(|(_, sound)| sound.event == event)
            .any(|(_, sound)| match sound.start.source {
                Source::WorldPoint(point) => {
                    let [px, py] = [point.0[0] as f32 / 1000.0, point.0[1] as f32 / 1000.0];
                    (px - sx).hypot(py - sy) <= max_dist
                }
                Source::Follow(follow) => units
                    .iter()
                    .find(|unit| {
                        u64::from(unit.id.index()) == follow.subject.name
                            && unit.id.generation() == follow.subject.generation
                    })
                    .is_some_and(|unit| {
                        (unit.pos.x.to_f32() - sx).hypot(unit.pos.y.to_f32() - sy) <= max_dist
                    }),
                Source::Listener => false,
            })
    }

    pub fn heard_events(&self) -> Vec<(u32, String)> {
        self.ear
            .heard
            .iter()
            .map(|(tick, sound)| (*tick, sound.event.clone()))
            .collect()
    }

    pub fn peak(&self) -> f32 {
        self.ear.peak
    }

    /// Sounds dropped for unexpected reasons (ignoring stock repeat throttling,
    /// lane-creep footstep/pre-attack refusals, `calc_distant_dsp`, and Axe's absent `Automaton`
    /// footstep layer).
    pub fn dropped_sounds_except(&self, ignore_decode_failed: &[&str]) -> Vec<String> {
        self.ear
            .unheard
            .iter()
            .filter(|(_, missed)| match &missed.why {
                Decision::Repeat => false,
                Decision::Refused => {
                    !(missed.event.starts_with("Creep_")
                        && (missed.event.ends_with(".Footstep")
                            || missed.event.ends_with(".PreAttack")))
                }
                Decision::Unsupported(why) => {
                    !why.contains("calc_distant_dsp")
                        && !why.contains("Hero_Axe.Footsteps.Automaton")
                }
                Decision::DecodeFailed(_) => !ignore_decode_failed.contains(&missed.event.as_str()),
                _ => true,
            })
            .map(|(tick, missed)| format!("{tick} {} {:?}", missed.event, missed.why))
            .collect()
    }

    pub fn dropped_sounds(&self) -> Vec<String> {
        self.dropped_sounds_except(&[])
    }

    #[track_caller]
    pub fn expect_aloud(&self, floor: f32) {
        self.expect_aloud_ignoring(floor, &[]);
    }

    #[track_caller]
    pub fn expect_aloud_ignoring(&self, floor: f32, ignore_decode_failed: &[&str]) {
        let peak = self.peak();
        let dropped = self.dropped_sounds_except(ignore_decode_failed);
        expect(
            (peak, peak > floor, dropped),
            Expected::contract(
                "aloud above the hearing bar with no dropped sounds",
                (peak, true, Vec::<String>::new()),
            ),
        );
    }

    #[track_caller]
    pub fn expect_heard(&self, sounds: &[(&str, usize)]) {
        let is_sky_turn = !sounds.is_empty()
            && sounds
                .iter()
                .all(|(event, _)| matches!(*event, "General.Night" | "General.Morning"));
        let floor = if is_sky_turn { 0.02 } else { 0.05 };
        let counted: Vec<_> = sounds
            .iter()
            .map(|(event, _)| (*event, self.heard(event)))
            .collect();
        let dropped = self.dropped_sounds();
        expect(
            (self.peak() > floor, counted, dropped),
            Expected::contract(
                "aloud, each so many times, and with no dropped sounds",
                (true, sounds.to_vec(), Vec::<String>::new()),
            ),
        );
    }

    pub fn effects(&self, part: &str) -> Vec<EffectSnapshot> {
        self.screen.effects(part)
    }

    pub fn pixel_of(&self, spot: Vec2, height: i64) -> [u32; 2] {
        let client = self.screen.presenter.client();
        client
            .pixel_of(at(self.screen.now), spot, height)
            .expect("spot is on the screen")
    }

    pub fn world_view(&self) -> WorldView {
        self.screen
            .presenter
            .world_view(at(self.screen.now))
            .expect("a world view")
    }

    pub fn unit_by_key(&self, part: &str) -> Option<UnitView> {
        self.units().into_iter().find(|unit| {
            unit.template
                .and_then(|template| template.key())
                .is_some_and(|key| key.contains(part))
        })
    }

    pub fn lift(&self, unit: EntityId) -> f32 {
        let seen = self.screen.presenter.match_snapshot(at(self.screen.now));
        let frame = seen.frame.expect("a match is on");
        frame.unit(unit).expect("unit in sight").lift().raw as f32 / 65536.0
    }

    pub fn wears(&self, unit: EntityId, modifier: &str) -> bool {
        self.unit(unit)
            .effects
            .iter()
            .any(|effect| effect.id.key() == Some(modifier))
    }

    pub fn heard_prefix(&self, prefix: &str) -> usize {
        self.ear
            .heard
            .iter()
            .filter(|(_, sound)| sound.event.starts_with(prefix))
            .count()
    }

    pub fn labels(&self) -> Vec<String> {
        let overlay = self.screen.presenter.client().world_overlay();
        let panels = overlay.bars().map(|bars| bars.ui().panels());
        panels
            .unwrap_or_default()
            .iter()
            .filter(|panel| panel.geometry.visible)
            .filter_map(|panel| panel.text.as_deref())
            .map(|text| text.trim().to_lowercase())
            .collect()
    }

    pub fn colored_above(
        &self,
        place: Vec2,
        above: i64,
        reach: u32,
        counts: impl Fn([u8; 3]) -> bool,
    ) -> usize {
        let [cx, cy] = self.pixel_of(place, above);
        let [width, height] = self.screen.size;
        let x0 = cx.saturating_sub(reach);
        let y0 = cy.saturating_sub(reach);
        let x1 = (cx + reach).min(width);
        let y1 = (cy + reach).min(height);
        if x1 <= x0 || y1 <= y0 {
            return 0;
        }
        self.screen
            .colours([
                x0 as usize,
                y0 as usize,
                (x1 - x0) as usize,
                (y1 - y0) as usize,
            ])
            .into_iter()
            .filter(|&px| counts(px))
            .count()
    }

    pub fn hero_bars(&self) -> usize {
        let client = self.screen.presenter.client();
        let bars = client.world_overlay().bars().expect("bars over units");
        bars.shown_plates()
            .filter(|plate| plate.kind.is_hero())
            .count()
    }

    pub fn set_hp(&mut self, unit: EntityId, hp: i32) {
        let hp = CheatHp::new(hp).expect("a health value");
        self.cheat(Cheat::SetVitals {
            target: Target::Unit(unit),
            vitals: CheatVitals::Hp(hp),
        });
    }

    pub fn hit(&mut self, target: EntityId, damage: u32, kind: DamageKind, attributed: bool) {
        self.cheat(Cheat::Hit {
            target: Target::Unit(target),
            amount: CheatHitDamage::new(damage).expect("a damage amount"),
            kind,
            attributed,
        });
    }

    pub fn hit_by_foe(&mut self, damage: u32, kind: DamageKind) {
        let own = self.own().id;
        let foe = self.foe.expect("a foe");
        self.select(foe);
        self.order(Action::UnitCheat {
            cheat: Cheat::Hit {
                target: Target::Unit(own),
                amount: CheatHitDamage::new(damage).expect("a damage amount"),
                kind,
                attributed: true,
            },
            skip_own_hero: true,
        });
        self.select(own);
    }

    /// Mean RGB channel difference around `spot` on the ground compared to `bare`.
    pub fn differs(&self, bare: &[u8], spot: Vec2, reach: u32) -> f32 {
        let [cx, cy] = self.pixel_of(spot, 0);
        let [width, height] = self.screen.size;
        let now = self.screen.picture();
        let (mut sum, mut count) = (0_u64, 0_u64);
        for row in cy.saturating_sub(reach)..(cy + reach).min(height) {
            for col in cx.saturating_sub(reach)..(cx + reach).min(width) {
                let first = ((row * width + col) * 4) as usize;
                for channel in first..first + 3 {
                    sum += u64::from(now[channel].abs_diff(bare[channel]));
                    count += 1;
                }
            }
        }
        sum as f32 / count.max(1) as f32
    }

    /// Pixels around `(place, above)` whose RGB differs from `before` by more than `delta` in any
    /// channel.
    pub fn changed_above(
        &self,
        before: &[u8],
        place: Vec2,
        above: i64,
        reach: u32,
        delta: u8,
    ) -> usize {
        let [cx, cy] = self.pixel_of(place, above);
        let [width, height] = self.screen.size;
        let now = self.screen.picture();
        let mut count = 0_usize;
        for row in cy.saturating_sub(reach)..(cy + reach).min(height) {
            for col in cx.saturating_sub(reach)..(cx + reach).min(width) {
                let first = ((row * width + col) * 4) as usize;
                if (0..3).any(|c| now[first + c].abs_diff(before[first + c]) > delta) {
                    count += 1;
                }
            }
        }
        count
    }

    /// Number of visible `AbilityButton` panels inside the match HUD's `abilities` bar.
    pub fn hud_ability_buttons(&self) -> usize {
        let ui = self.screen.ui();
        let Some(bar) = ui
            .panels()
            .iter()
            .find(|panel| panel.name.as_deref() == Some("abilities") && ui.is_panel_shown(panel.id))
            .map(|panel| panel.id)
        else {
            return 0;
        };
        ui.descendants(bar)
            .expect("abilities bar panels")
            .iter()
            .filter(|panel| {
                panel.name.as_deref() == Some("AbilityButton") && ui.is_panel_shown(panel.id)
            })
            .count()
    }

    /// The resident model link currently staged for `unit`.
    pub fn actor_model(&self, unit: EntityId) -> Option<Link<Model>> {
        self.screen
            .presenter
            .client()
            .cast()
            .animated_actors()
            .find(|actor| {
                actor.instance_key.slot == unit.index()
                    && actor.instance_key.generation == unit.generation()
            })
            .map(|actor| actor.rig.model)
    }

    /// Current rendered Z height (world units) of `unit`'s base body (live or corpse) from the
    /// client's draw frame.
    pub fn actor_z(&mut self, unit: EntityId) -> Option<f32> {
        let now = at(self.screen.now);
        let prepared = self
            .screen
            .presenter
            .client_mut()
            .build_draw_frame(now)
            .expect("build draw frame")?;
        prepared
            .draw
            .actors
            .iter()
            .find(|actor| {
                actor.draw_key.instance_key.slot == unit.index()
                    && actor.draw_key.instance_key.generation == unit.generation()
                    && actor.draw_key.part == 0
            })
            .map(|actor| actor.instance.from.origin[2] as f32 / 65536.0)
    }

    /// Evaluates every live effect matching `root_part` on CPU for `frames` 60-fps steps and
    /// collects `(system_path, positions, radii)` across the whole tree.
    pub fn evaluate_live_particles(
        &self,
        root_part: &str,
        frames: usize,
    ) -> Vec<EvaluatedParticles> {
        fn collect(node: &SystemInstance, out: &mut Vec<EvaluatedParticles>) {
            let pool = node.particles();
            if !pool.is_empty() {
                let positions = pool.pos().iter().map(|p| [p.x, p.y, p.z]).collect();
                let radii = pool.radius().to_vec();
                out.push((node.definition().path.to_string(), positions, radii));
            }
            for child in node.children() {
                collect(child, out);
            }
        }

        let mut out = Vec::new();
        for live in self.screen.presenter.client().live_effects() {
            if !live.tree.definition.path.contains(root_part) {
                continue;
            }
            let mut sim =
                CpuParticleSim::new(Arc::clone(&live.tree.definition), live.start, &live.points);
            let mut t = live.start.at.micros();
            for _ in 0..frames {
                t += 16_667;
                if sim.advance(GameTime::from_micros(t), &live.points).is_err() {
                    break;
                }
            }
            collect(sim.root(), &mut out);
        }
        out
    }

    /// Mean RGB colour of the world viewport excluding HUD margins.
    pub fn mean_world_light(&self) -> [f64; 3] {
        let now = self.screen.picture();
        let [width, height] = self.screen.size.map(|side| side as usize);
        let (mut sums, mut count) = ([0_u64; 3], 0_u64);
        for y in (height / 12 + 1)..(height * 4 / 5) {
            for x in (width / 6 + 1)..width {
                let at_px = (y * width + x) * 4;
                for band in 0..3 {
                    sums[band] += u64::from(now[at_px + band]);
                }
                count += 1;
            }
        }
        sums.map(|sum| sum as f64 / count.max(1) as f64)
    }
}

/// An in-process `dotaoss_world::LocalMatch` feeding a real [`Stage`] (seat 0, Radiant) while
/// exposing every authoritative server event and allowing direct commands on both seats.
pub(in super::super) struct DirectStage {
    pub stage: Stage,
    local: dotaoss_world::local::LocalMatch,
    seat_count: usize,
    seqs: [u32; 2],
    pending: [Vec<dotaoss_proto::OutgoingOrder>; 2],
    pub events: Vec<dotaoss_proto::EventKind>,
    pub seat1_units: Vec<UnitView>,
}

impl DirectStage {
    pub fn new(
        map: dotaoss_proto::MapId,
        preset: dotaoss_proto::RulePreset,
        neutral_items: bool,
        heroes: &[HeroId],
    ) -> Self {
        use dotaoss_proto::{Pick, PlayerId, Role, SeatKey, ServerMsg, TickMode, TickRate};
        use dotaoss_world::{LocalMatchKits as _, MatchConfig, local::LocalMatch};

        let picks: Vec<Pick> = heroes
            .iter()
            .enumerate()
            .map(|(i, &hero)| Pick {
                slot: SlotId::new(i as u8).expect("valid slot"),
                team: if i == 0 { Team::Radiant } else { Team::Dire },
                hero,
            })
            .collect();
        let seat_count = picks.len();
        let tick_rate = TickRate::DOTA;
        let match_cfg = MatchConfig {
            match_id: 7,
            master_key: [7u8; 32],
            stream: 1,
            picks,
            map,
            mode: TickMode::Realtime,
            ack_timeout_ticks: 0,
            cheats: true,
            spawn_modifiers: Vec::new(),
            immortal_structures: false,
            immortal_heroes: false,
            starting_gold_lost: Vec::new(),
            rules: dotaoss_core::rules_for_rate(map, preset, tick_rate),
            catalogue: dotaoss_core::Catalogue::FULL,
            economy_events: Vec::new(),
            neutral_items,
            death_limit_override: None,
            fixed_respawn_override: None,
            skip_fountain_linger: false,
        };
        let (local, mut opening) = LocalMatch::new(&match_cfg, &[]).expect("local direct match");
        let seat1_units = if opening.len() > 1 {
            opening[1]
                .iter()
                .rev()
                .find_map(|msg| match msg {
                    ServerMsg::Tick(rec) => Some(rec.view.units.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let seat_opening = opening.swap_remove(0);

        let mut stage = Stage::of_session(Match::network(), VIEW);
        for _ in 0..30 {
            stage.step_frame();
        }
        stage
            .screen
            .presenter
            .input(
                at(stage.screen.now),
                Input::Connect {
                    name: "player".into(),
                    role: Role::Player,
                },
            )
            .expect("connect direct player");
        stage.step_frame();
        stage
            .screen
            .presenter
            .on_server_msg(
                at(stage.screen.now),
                ServerMsg::Welcome {
                    player_id: PlayerId(1),
                    slot: Some(SlotId::of::<0>()),
                    tick_rate: tick_rate.per_second(),
                    mode: TickMode::Realtime,
                    rejoin: SeatKey([0; 32]),
                },
            )
            .expect("welcome");
        for msg in seat_opening {
            stage
                .screen
                .presenter
                .on_server_msg(at(stage.screen.now), msg)
                .expect("opening message");
        }
        for _ in 0..40 {
            stage.step_frame();
            if stage.screen.presenter.phase() == Phase::Playing {
                break;
            }
        }
        expect(
            stage.screen.presenter.phase(),
            Expected::contract("the direct match starts", Phase::Playing),
        );
        Self {
            stage,
            local,
            seat_count,
            seqs: [0; 2],
            pending: [Vec::new(), Vec::new()],
            events: Vec::new(),
            seat1_units,
        }
    }

    pub fn cheat(&mut self, seat: usize, unit: Option<EntityId>, cheat: Cheat) {
        self.seqs[seat] += 1;
        let seen = dotaoss_proto::Tick::new(self.stage.tick());
        self.pending[seat].push(dotaoss_proto::OutgoingOrder::cheat(
            self.seqs[seat],
            unit,
            cheat,
            seen,
        ));
    }

    pub fn order(&mut self, seat: usize, unit: Option<EntityId>, order: dotaoss_proto::Order) {
        self.seqs[seat] += 1;
        let seen = dotaoss_proto::Tick::new(self.stage.tick());
        self.pending[seat].push(dotaoss_proto::OutgoingOrder::unit(
            self.seqs[seat],
            unit,
            order,
            seen,
            dotaoss_proto::QueueMode::Now,
        ));
    }

    pub fn step_ticks(&mut self, count: usize, mut film: Option<&mut Film>) {
        use dotaoss_proto::ServerMsg;

        for _ in 0..count {
            let s0 = std::mem::take(&mut self.pending[0]);
            let s1 = std::mem::take(&mut self.pending[1]);
            let slices: [&[dotaoss_proto::OutgoingOrder]; 2] = [&s0, &s1];
            let mut step = self
                .local
                .step_with_lines(&slices[..self.seat_count], &[])
                .expect("step direct match");
            if step.streams.len() > 1 {
                for msg in &step.streams[1] {
                    if let ServerMsg::Tick(rec) = msg {
                        self.seat1_units = rec.view.units.clone();
                    }
                }
            }
            for msg in step.streams.swap_remove(0) {
                if let ServerMsg::Tick(ref rec) = msg {
                    self.events.extend(rec.events.iter().cloned());
                }
                self.stage
                    .screen
                    .presenter
                    .on_server_msg(at(self.stage.screen.now), msg)
                    .expect("deliver direct tick");
            }
            for _ in 0..2 {
                self.stage.step_frame();
                if let Some(ref mut f) = film {
                    self.stage.record_frame(f);
                }
            }
        }
    }
}
