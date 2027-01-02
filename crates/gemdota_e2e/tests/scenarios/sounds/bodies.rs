//! What bodies sound like as they move, swing, and fall.
use super::{
    LOUD_FLOOR,
    ear::{Ear, times},
    hero_id, roster_bundle, roster_dir,
};
use crate::scenarios::{
    Permit, gpu_permit,
    screen::{Screen, at as screen_at},
};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Cheat, EffectId, EntityId, HeroId, SlotId, Target, UnitView, Vec2,
};
use gemdota_assets::{Cache, Pack};
use gemdota_audio::{AudioGains, DeviceReader, SAMPLE_RATE};
use gemdota_client::audio::Sounded;
use gemdota_engine::api::{Action, Phase};
use gemdota_particles::CpIndex;
use gemdota_testkit::{Expected, expect};
use std::{collections::BTreeSet, sync::Arc};

/// A headless hero demo on the shared roster pack with music muted.
struct BodyEar {
    ear: Ear,
    cache: &'static Cache,
    pack: &'static Arc<Pack>,
}

impl BodyEar {
    fn open(hero: HeroId, maxed: bool) -> Self {
        let (_, cache, pack) = roster_bundle();
        let mut ear = Ear::before(Arc::clone(pack));
        ear.client.set_audio_gains(AudioGains {
            music: 0,
            ..AudioGains::UNITY
        });
        let at = ear.now();
        ear.client.launch_demo(at, hero).expect("launch demo");
        let mut body = Self { ear, cache, pack };
        for _ in 0..300 {
            body.step(1);
            if body.ear.client.phase() == Phase::Playing {
                break;
            }
        }
        body.cheat(Cheat::CreepSpawning { on: false });
        if maxed {
            body.cheat(Cheat::Levels { count: 29 });
            body.cheat(Cheat::MaxAbilities);
            body.cheat(Cheat::Wtf { on: true });
        }
        body.step(10);
        body
    }

    fn step(&mut self, frames: usize) {
        for _ in 0..frames {
            let at = self.ear.now();
            let (blocking, prefetch) = self.ear.client.desired_shard_requests_prioritized();
            if !blocking.is_empty() || !prefetch.is_empty() {
                for request in blocking.into_iter().chain(prefetch) {
                    let bundle = self.cache.load(self.pack, request).expect("load bundle");
                    self.ear
                        .client
                        .on_pack_ready(at, bundle)
                        .expect("publish bundle");
                }
                self.ear.client.hydrate_pack(at);
            }
            self.ear.frame();
        }
    }

    fn cheat(&mut self, cheat: Cheat) {
        self.ear.order(Action::Setup(cheat));
        self.step(3);
    }

    fn own(&mut self) -> UnitView {
        self.ear.hero()
    }

    fn units(&mut self) -> Vec<UnitView> {
        let at = self.ear.now();
        self.ear
            .client
            .world_view(at)
            .map(|view| view.units.clone())
            .unwrap_or_default()
    }

    fn spawn_foe(&mut self, hero: HeroId, offset: [i32; 2]) -> EntityId {
        let before: BTreeSet<EntityId> = self.units().into_iter().map(|u| u.id).collect();
        let at = self.own().pos + Vec2::from_ints(offset[0], offset[1]);
        self.cheat(Cheat::CreateHero {
            hero,
            enemy: true,
            at,
        });
        self.cheat(Cheat::LevelBots { count: 29 });
        self.step(10);
        self.units()
            .into_iter()
            .find(|u| u.hero == Some(hero) && !before.contains(&u.id))
            .expect("spawned foe")
            .id
    }

    fn cast(&mut self, key: &str, target: Target) {
        let ability = AbilityId::from_key(key).expect("a stock ability");
        let own = self.own();
        let slot = own
            .abilities
            .iter()
            .position(|held| held.id == ability)
            .unwrap_or_else(|| panic!("hero lacks {key}"));
        self.ear.order(Action::Cast(
            AbilitySlot::new(slot as u8).expect("valid slot"),
            target,
        ));
    }

    fn sequence(&self, id: EntityId) -> String {
        self.ear
            .client
            .cast()
            .sequence(id)
            .unwrap_or_default()
            .to_owned()
    }

    fn heard_at(&self, event: &str) -> Vec<u32> {
        self.ear
            .heard
            .iter()
            .filter_map(|(tick, sound)| (sound.event == event).then_some(*tick))
            .collect()
    }

    fn heard_prefix(&self, prefix: &str) -> usize {
        self.ear
            .heard
            .iter()
            .filter(|(_, sound)| sound.event.starts_with(prefix))
            .count()
    }

    fn heard_case_insensitive(&self, event: &str) -> usize {
        self.ear
            .heard
            .iter()
            .filter(|(_, sound)| sound.event.eq_ignore_ascii_case(event))
            .count()
    }
}

/// A GPU-backed `Screen` with full `Sounded` history and music muted.
struct BodyScreen {
    screen: Screen,
    device: DeviceReader,
    block: Vec<f32>,
    heard: Vec<(u32, Sounded)>,
    peak: f32,
    tick_peak: f32,
    _gpu: Permit,
}

impl BodyScreen {
    fn open(hero: HeroId, maxed: bool) -> Self {
        let gpu = gpu_permit();
        let mut screen = Screen::new(roster_dir(), [1280, 720]);
        screen.play_demo(hero);
        let client = screen.presenter.client_mut();
        let gains = AudioGains {
            music: 0,
            ..client.audio_gains()
        };
        client.set_audio_gains(gains);
        client.take_sounded();
        let device = screen
            .presenter
            .supervisor_mut()
            .attach(SAMPLE_RATE, 2)
            .expect("attach stereo device");
        let mut stage = Self {
            screen,
            device,
            block: vec![0.0; 2 * SAMPLE_RATE as usize / 60],
            heard: Vec::new(),
            peak: 0.0,
            tick_peak: 0.0,
            _gpu: gpu,
        };
        stage.cheat(Cheat::CreepSpawning { on: false });
        if maxed {
            stage.cheat(Cheat::Levels { count: 29 });
            stage.cheat(Cheat::MaxAbilities);
            stage.cheat(Cheat::Wtf { on: true });
        }
        stage.ticks(8);
        stage
    }

    fn ticks(&mut self, count: usize) {
        self.tick_peak = 0.0;
        for _ in 0..2 * count {
            self.screen.settle();
            self.device.fill(&mut self.block);
            let frame_peak = self.block.iter().fold(0.0f32, |peak, v| peak.max(v.abs()));
            self.tick_peak = self.tick_peak.max(frame_peak);
            self.peak = self.peak.max(frame_peak);
            let tick = self.screen.tick();
            let sounded = self.screen.presenter.client_mut().take_sounded();
            self.heard
                .extend(sounded.into_iter().map(|sound| (tick, sound)));
        }
    }

    fn cheat(&mut self, cheat: Cheat) {
        self.screen.order(Action::Setup(cheat));
        self.ticks(3);
    }

    fn forget(&mut self) {
        self.screen.presenter.client_mut().take_sounded();
        self.heard.clear();
        self.peak = 0.0;
        self.tick_peak = 0.0;
    }

    fn units(&self) -> Vec<UnitView> {
        let snap = self
            .screen
            .presenter
            .match_snapshot(screen_at(self.screen.now));
        snap.frame
            .as_ref()
            .map(|frame| frame.units().map(|u| u.observation().clone()).collect())
            .unwrap_or_default()
    }

    fn own(&self) -> UnitView {
        let snap = self
            .screen
            .presenter
            .match_snapshot(screen_at(self.screen.now));
        snap.frame
            .as_ref()
            .and_then(|frame| frame.hero(SlotId::of::<0>()))
            .expect("own hero")
            .observation()
            .clone()
    }

    fn spawn_foe(&mut self, hero: HeroId, offset: [i32; 2]) -> EntityId {
        let before: BTreeSet<EntityId> = self.units().into_iter().map(|u| u.id).collect();
        let at = self.own().pos + Vec2::from_ints(offset[0], offset[1]);
        self.cheat(Cheat::CreateHero {
            hero,
            enemy: true,
            at,
        });
        self.cheat(Cheat::LevelBots { count: 29 });
        self.ticks(10);
        self.units()
            .into_iter()
            .find(|u| u.hero == Some(hero) && !before.contains(&u.id))
            .expect("spawned foe")
            .id
    }

    fn cast(&mut self, key: &str, target: Target) {
        let ability = AbilityId::from_key(key).expect("a stock ability");
        let own = self.own();
        let slot = own
            .abilities
            .iter()
            .position(|held| held.id == ability)
            .unwrap_or_else(|| panic!("hero lacks {key}"));
        self.screen.order(Action::Cast(
            AbilitySlot::new(slot as u8).expect("valid slot"),
            target,
        ));
    }

    fn heard_count(&self, event: &str) -> usize {
        self.heard
            .iter()
            .filter(|(_, sound)| sound.event == event)
            .count()
    }

    fn heard_prefix(&self, prefix: &str) -> usize {
        self.heard
            .iter()
            .filter(|(_, sound)| sound.event.starts_with(prefix))
            .count()
    }

    fn sequence(&self, id: EntityId) -> String {
        self.screen
            .presenter
            .client()
            .cast()
            .sequence(id)
            .unwrap_or_default()
            .to_owned()
    }
}

struct Fighter {
    key: &'static str,
    sounds: &'static str,
    missile: Option<&'static str>,
    hit: &'static str,
}

const FIGHTERS: [Fighter; 5] = [
    Fighter {
        key: "arc_warden",
        sounds: "Hero_ArcWarden",
        missile: Some("arc_warden_base_attack.vpcf"),
        hit: "ProjectileImpact",
    },
    Fighter {
        key: "axe",
        sounds: "Hero_Axe",
        missile: None,
        hit: "Attack.Impact",
    },
    Fighter {
        key: "bane",
        sounds: "Hero_Bane",
        missile: Some("bane_projectile.vpcf"),
        hit: "ProjectileImpact",
    },
    Fighter {
        key: "batrider",
        sounds: "Hero_Batrider",
        missile: Some("batrider_base_attack.vpcf"),
        hit: "ProjectileImpact",
    },
    Fighter {
        key: "beastmaster",
        sounds: "Hero_Beastmaster",
        missile: None,
        hit: "Attack.Impact",
    },
];

#[test]
fn each_hero_is_seen_and_heard_to_strike_and_to_fall() {
    for fighter in &FIGHTERS {
        let mut stage = BodyScreen::open(hero_id(fighter.key), true);
        let foe = stage.spawn_foe(HeroId::SVEN, [220, 0]);
        stage.ticks(300);
        stage.forget();
        stage.screen.order(Action::Attack(Target::Unit(foe)));
        let mut drawn = 0u32;
        for _ in 0..45 {
            stage.ticks(1);
            if let Some(missile) = fighter.missile {
                drawn = drawn.max(stage.screen.drawn(missile));
            }
        }
        let attack = format!("{}.Attack", fighter.sounds);
        let hit = format!("{}.{}", fighter.sounds, fighter.hit);
        let strike_ok = (
            fighter.key,
            drawn > 0,
            stage.heard_count(&attack) > 0,
            stage.heard_count(&hit) > 0,
            stage.heard_prefix(fighter.key) > 0,
            stage.peak > LOUD_FLOOR,
        );
        expect(
            strike_ok,
            Expected::contract(
                "hero attacks aloud with its stock missile if ranged and voice",
                (
                    fighter.key,
                    fighter.missile.is_some(),
                    true,
                    true,
                    true,
                    true,
                ),
            ),
        );

        stage.screen.order(Action::Stop);
        stage.ticks(15);
        stage.forget();
        stage.cheat(Cheat::Suicide);
        stage.ticks(60);
        expect(
            (
                fighter.key,
                stage.heard_prefix(fighter.key) > 0,
                stage.heard_prefix("BodyImpact_Common") > 0,
                stage.peak > LOUD_FLOOR,
            ),
            Expected::contract(
                "hero dies with last words and a body impact aloud",
                (fighter.key, true, true, true),
            ),
        );
    }
}

fn gpu_face_answer(key: &str) -> [usize; 3] {
    let mut stage = BodyScreen::open(hero_id(key), false);
    stage.screen.presenter.client_mut().still_faces();
    stage.ticks(360);
    stage.forget();
    let to = stage.own().pos + Vec2::from_ints(300, 0);
    stage.screen.order(Action::Move(to));
    let mut most = 0usize;
    let mut last = 0usize;
    for _ in 0..180 {
        stage.ticks(1);
        let speaking = stage.screen.presenter.speaking();
        most = most.max(speaking);
        last = speaking;
    }
    expect(
        (key, stage.peak > LOUD_FLOOR),
        Expected::contract("voice answer is audible", (key, true)),
    );
    [stage.heard_prefix(key), most, last]
}

#[test]
fn heroes_with_a_mouth_move_it_while_they_answer_an_order() {
    let told = ["axe", "bane", "batrider", "beastmaster"].map(gpu_face_answer);
    expect(
        told,
        Expected::contract(
            "each hero answers once, moves its faces (Bane moves four), and rests afterwards",
            [[1, 2, 0], [1, 4, 0], [1, 2, 0], [1, 2, 0]],
        ),
    );
}

#[test]
#[ignore = "red: GD-G02-010: nothing binds arc_warden_talk or drives CP12 with Arc Warden's voice loudness"]
fn arc_warden_glows_at_his_helmet_as_he_answers_an_order() {
    let mut stage = BodyScreen::open(hero_id("arc_warden"), false);
    stage.screen.presenter.client_mut().still_faces();
    stage.ticks(360);
    stage.forget();
    let to = stage.own().pos + Vec2::from_ints(300, 0);
    stage.screen.order(Action::Move(to));
    let cp12 = CpIndex::new(12).expect("cp 12");
    let mut drawn = 0u32;
    let mut loud_cp12_levels = BTreeSet::new();
    let mut saw_live_at_rest = false;
    let mut rest_cp12 = 0.0f32;
    for tick in 1..=200 {
        stage.ticks(1);
        drawn = drawn.max(stage.screen.drawn("arc_warden_talk.vpcf"));
        let mut live = false;
        let mut frame_cp12 = 0.0f32;
        for effect in stage.screen.presenter.client().live_effects() {
            if effect.tree.definition.path.contains("arc_warden_talk") {
                live = true;
                frame_cp12 = frame_cp12.max(effect.points[cp12].pos.length());
            }
        }
        if live && frame_cp12 > 0.0 && stage.tick_peak > LOUD_FLOOR {
            loud_cp12_levels.insert((frame_cp12 * 1000.0) as u32);
        }
        if tick > 170 && live {
            saw_live_at_rest = true;
            rest_cp12 = rest_cp12.max(frame_cp12);
        }
    }
    expect(
        (
            stage.heard_prefix("arc_warden_"),
            stage.peak > LOUD_FLOOR,
            drawn > 0,
            loud_cp12_levels.len() >= 3,
            saw_live_at_rest && rest_cp12 == 0.0,
        ),
        Expected::contract(
            "Arc Warden answers once aloud while arc_warden_talk is drawn, CP12 tracks varying voice loudness per tick, and CP12 returns to 0 once the line ends with the effect still alive",
            (1, true, true, true, true),
        ),
    );
}

fn walk_steps_for(key: &str, event: &str) -> (bool, bool, usize) {
    let mut body = BodyEar::open(hero_id(key), false);
    body.step(300);
    let from = body.own().pos;
    body.ear.forget();
    body.ear.order(Action::Move(from + Vec2::from_ints(900, 0)));
    body.step(60);
    let moved = body.own().pos != from;
    let count = body.heard_case_insensitive(event);
    (moved, body.ear.peak > LOUD_FLOOR, count)
}

#[test]
fn heroes_are_heard_to_walk() {
    for (key, event) in [
        ("axe", "Hero_Axe.Footsteps"),
        ("beastmaster", "Hero_Beastmaster.Footsteps"),
        ("arc_warden", "Hero_ArcWarden.Footsteps"),
    ] {
        let (moved, loud, steps) = walk_steps_for(key, event);
        expect(
            (key, moved, loud, steps >= 2),
            Expected::contract(
                "hero walks aloud with at least two footsteps in two seconds",
                (key, true, true, true),
            ),
        );
    }
}

#[test]
fn the_wings_of_batriders_bat_are_heard_as_he_flies() {
    let (moved, loud, beats) = walk_steps_for("batrider", "Hero_Batrider.Wings");
    expect(
        (moved, loud, beats >= 2),
        Expected::contract(
            "Batrider moves aloud with at least two wing beats in two seconds",
            (true, true, true),
        ),
    );
}

#[test]
fn each_hero_answers_with_moving_lips_and_runs() {
    for (name, voice) in [
        ("bex", "bex_"),
        ("bloodseeker", "bloodseeker_"),
        ("bounty_hunter", "bounty_hunter_"),
        ("brewmaster", "brewmaster_"),
        ("bristleback", "bristleback_"),
    ] {
        let mut stage = BodyScreen::open(hero_id(name), false);
        stage.screen.presenter.client_mut().still_faces();
        stage.ticks(240);
        stage.forget();
        let me = stage.own().id;
        let to = stage.own().pos + Vec2::from_ints(500, 0);
        stage.screen.order(Action::Move(to));
        let mut most = 0usize;
        let mut last = 0usize;
        let mut ran = false;
        for _ in 0..180 {
            stage.ticks(1);
            let speaking = stage.screen.presenter.speaking();
            most = most.max(speaking);
            last = speaking;
            let seq = stage.sequence(me);
            ran |= !seq.is_empty() && !seq.to_ascii_lowercase().contains("idle");
        }
        let lines = stage.heard_prefix(voice);
        expect(
            (
                name,
                lines,
                most >= 2,
                last < most,
                ran,
                stage.peak > LOUD_FLOOR,
            ),
            Expected::contract(
                "each hero answers once aloud, moves world and portrait lips, rests, and leaves idle",
                (name, 1, true, true, true, true),
            ),
        );
    }
}

#[test]
#[ignore = "red: GD-G04-009: Broodmother's Death sound fires on death and again late in her death animation"]
fn a_broodmother_breathes_her_last_once() {
    let mut body = BodyEar::open(hero_id("broodmother"), true);
    body.ear.forget();
    let fell = body.ear.tick();
    body.cheat(Cheat::Suicide);
    body.step(85);
    let after: Vec<u32> = body
        .heard_at("Hero_Broodmother.Death")
        .into_iter()
        .map(|tick| tick.saturating_sub(fell))
        .collect();
    let late_once = after.len() == 1 && after[0] > 45;
    expect(
        (body.ear.peak > LOUD_FLOOR, late_once, &after),
        Expected::contract(
            "Broodmother's death sound plays once late in her death animation",
            (true, true, &after),
        ),
    );
}

#[test]
fn heroes_of_the_group_move_their_faces_while_they_answer() {
    for hero in ["broodmother", "centaur", "chaos_knight", "chen", "clinkz"] {
        let [lines, most, last] = gpu_face_answer(hero);
        expect(
            (hero, lines, most > 0, last > 0),
            Expected::contract(
                "each hero answers once aloud; every unhelmeted hero moves its face and rests",
                (hero, 1, hero != "chaos_knight", false),
            ),
        );
    }
}

const GROUP_FIVE_HEROES: [(HeroId, &str, Option<&str>); 5] = [
    (
        HeroId::CRYSTAL_MAIDEN,
        "crystalmaiden",
        Some("Hero_Crystal.Footsteps"),
    ),
    (
        HeroId::DARK_SEER,
        "dark_seer",
        Some("Hero_Dark_Seer.Footsteps"),
    ),
    (HeroId::DARK_WILLOW, "dark_willow", None),
    (
        HeroId::DAWNBREAKER,
        "dawnbreaker",
        Some("Hero_Dawnbreaker.Footsteps"),
    ),
    (HeroId::DAZZLE, "dazzle", Some("Hero_Dazzle.Footsteps")),
];

#[test]
fn each_hero_is_seen_and_heard_to_walk() {
    for (hero, name, steps) in GROUP_FIVE_HEROES {
        let mut body = BodyEar::open(hero, true);
        let from = body.own().pos;
        body.ear.forget();
        body.ear
            .order(Action::Move(from + Vec2::from_ints(-700, 0)));
        body.step(55);
        let gone = (from.x.raw - body.own().pos.x.raw) >> 16;
        let step_ok = steps.is_none_or(|event| times(&body.ear.heard, event) >= 2);
        let loud_ok = steps.is_none() || body.ear.peak > LOUD_FLOOR;
        expect(
            (name, gone > 250, step_ok, loud_ok),
            Expected::contract(
                "each hero moves over 250 units and plays its footsteps aloud if grounded",
                (name, true, true, true),
            ),
        );
    }
}

#[test]
fn each_hero_is_seen_to_fall_and_heard_to_cry_as_it_dies() {
    for (hero, name, _) in GROUP_FIVE_HEROES {
        let mut body = BodyEar::open(hero, true);
        body.ear.forget();
        body.cheat(Cheat::Suicide);
        body.step(50);
        let cry = format!("sounds/vo/{name}/");
        let cries = body
            .ear
            .heard
            .iter()
            .filter(|(_, sound)| sound.clip.starts_with(&cry) && sound.clip.contains("death"))
            .count();
        expect(
            (name, cries, body.ear.peak > LOUD_FLOOR),
            Expected::contract(
                "each hero cries out once from its voice folder aloud as it dies",
                (name, 1, true),
            ),
        );
    }
}

#[test]
fn a_foe_is_heard_to_cry_out_as_it_is_struck() {
    let mut body = BodyEar::open(HeroId::DAZZLE, true);
    let axe = body.spawn_foe(HeroId::AXE, [300, 0]);
    body.ear.forget();
    body.ear.order(Action::Attack(Target::Unit(axe)));
    body.step(150);
    let lines = body
        .ear
        .heard
        .iter()
        .filter(|(_, sound)| sound.clip.starts_with("sounds/vo/axe/"))
        .count();
    expect(
        (lines > 0, body.ear.peak > LOUD_FLOOR),
        Expected::contract("struck foe cries out aloud", (true, true)),
    );
}

#[test]
#[ignore = "red: GD-G11-026: Lion walks without playing Hero_Lion.Footsteps"]
fn lion_is_seen_and_heard_to_walk() {
    let mut body = BodyEar::open(HeroId::LION, false);
    let me = body.own().id;
    let stood = body.sequence(me);
    let from = body.own().pos;
    body.ear.forget();
    body.ear
        .order(Action::Move(from + Vec2::from_ints(-250, -100)));
    body.step(18);
    let moved_pose = body.sequence(me) != stood;
    let moved_pos = body.own().pos != from;
    body.step(30);
    let steps = times(&body.ear.heard, "Hero_Lion.Footsteps");
    expect(
        (moved_pose, moved_pos, steps > 0, body.ear.peak > LOUD_FLOOR),
        Expected::contract(
            "Lion animates, walks, and plays Hero_Lion.Footsteps aloud",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-006: Lion's Fist of Death attacks play Hero_Lion.Attack instead of Hero_Lion.Punch.Attack"]
fn a_blow_with_the_fist_of_death_sounds_like_a_fist() {
    let mut stage = BodyScreen::open(HeroId::LION, true);
    let enemy = stage.spawn_foe(HeroId::AXE, [200, 0]);
    stage.cast("lion_finger_of_death", Target::Unit(enemy));
    stage.ticks(45);
    let fist_drawn = stage.screen.drawn("lion_fistofdeath_buff");
    stage.forget();
    stage.screen.order(Action::Attack(Target::Unit(enemy)));
    let mut bolts = 0u32;
    for _ in 0..60 {
        stage.ticks(1);
        bolts = bolts.max(stage.screen.drawn("lion_base_attack"));
    }
    let fists = stage.heard_count("Hero_Lion.Punch.Attack");
    let staffs = stage.heard_count("Hero_Lion.Attack");
    expect(
        (
            fist_drawn > 0,
            bolts == 0,
            stage.peak > LOUD_FLOOR,
            fists > 0,
            staffs,
        ),
        Expected::contract(
            "burning fist draws its buff, fires no staff bolts, and plays Punch.Attack without Attack",
            (true, true, true, true, 0),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-027: Lone Druid in True Form attacks without TrueForm.PreAttack and TrueForm.Attack"]
fn a_druid_in_his_true_form_is_seen_and_heard_to_strike_with_his_paws() {
    let mut body = BodyEar::open(hero_id("lone_druid"), true);
    let foe = body.spawn_foe(HeroId::AXE, [150, 0]);
    body.cast("lone_druid_true_form", Target::None);
    body.step(75);
    body.ear.forget();
    let me = body.own().id;
    body.ear.order(Action::Attack(Target::Unit(foe)));
    let mut bear_seq = false;
    for _ in 0..45 {
        body.step(1);
        bear_seq |= body.sequence(me).contains("tf_");
    }
    let missing: Vec<&str> = [
        "Hero_LoneDruid.TrueForm.PreAttack",
        "Hero_LoneDruid.TrueForm.Attack",
    ]
    .into_iter()
    .filter(|event| times(&body.ear.heard, event) == 0)
    .collect();
    expect(
        (bear_seq, body.ear.peak > LOUD_FLOOR, missing),
        Expected::contract(
            "True Form strikes in bear animation aloud with TrueForm.PreAttack and TrueForm.Attack",
            (true, true, Vec::<&str>::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-005: Marci's blow after an Unleash flurry replays Hero_Marci.PreAttack on every tick"]
fn a_blow_after_a_flurry_is_heard_to_begin_once() {
    let mut body = BodyEar::open(hero_id("marci"), true);
    let foe = body.spawn_foe(HeroId::AXE, [150, 0]);
    body.cast("marci_unleash", Target::None);
    body.step(20);
    body.ear.forget();
    let me = body.own().id;
    body.ear.order(Action::Attack(Target::Unit(foe)));
    let mut attacked = false;
    for _ in 0..70 {
        body.step(1);
        attacked |= body.sequence(me).contains("marci_attack");
    }
    let (mut most, mut begun) = (0usize, 0usize);
    for (_, sound) in &body.ear.heard {
        match sound.event.as_str() {
            "Hero_Marci.PreAttack" => begun += 1,
            "Hero_Marci.Flurry.Attack" | "Hero_Marci.Attack" => begun = 0,
            _ => {}
        }
        most = most.max(begun);
    }
    expect(
        (attacked, most),
        Expected::contract(
            "at most one Hero_Marci.PreAttack plays before each blow after a flurry",
            (true, 1),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-031: Unleash flurry punches omit Hero_Marci.Flurry.PreAttack and marci_unleash_attack.vpcf"]
fn the_punches_of_a_flurry_are_seen_and_heard_as_punches() {
    let mut stage = BodyScreen::open(hero_id("marci"), true);
    let foe = stage.spawn_foe(HeroId::AXE, [150, 0]);
    stage.cast("marci_unleash", Target::None);
    stage.ticks(20);
    stage.forget();
    stage.screen.order(Action::Attack(Target::Unit(foe)));
    let mut streaks = 0u32;
    for _ in 0..25 {
        stage.ticks(1);
        streaks = streaks.max(stage.screen.drawn("marci_unleash_attack.vpcf"));
    }
    expect(
        (
            stage.heard_count("Hero_Marci.Flurry.Attack") > 0,
            stage.peak > LOUD_FLOOR,
            stage.heard_count("Hero_Marci.Flurry.PreAttack") > 0,
            streaks > 0,
        ),
        Expected::contract(
            "Unleash flurry punches play Flurry.Attack and Flurry.PreAttack aloud and draw marci_unleash_attack.vpcf",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-017: Hero_Luna.Death fires on the death tick instead of 20..=30 ticks into luna_death"]
fn the_mount_of_luna_cries_out_as_it_goes_down() {
    let mut body = BodyEar::open(HeroId::LUNA, true);
    let me = body.own().id;
    body.ear.forget();
    body.cheat(Cheat::Suicide);
    let mut fell_anim = false;
    for _ in 0..85 {
        body.step(1);
        fell_anim |=
            body.ear.client.cast().has_corpse(me) || body.sequence(me).contains("luna_death");
    }
    let died = body
        .ear
        .heard
        .iter()
        .find(|(_, sound)| sound.event.starts_with("luna_luna_death_"))
        .map(|(tick, _)| *tick);
    let cry = body.heard_at("Hero_Luna.Death").into_iter().next();
    let delay = died.zip(cry).map(|(d, c)| c.saturating_sub(d));
    expect(
        (
            died.is_some(),
            fell_anim,
            body.ear.peak > LOUD_FLOOR,
            delay.is_some_and(|d| (20..=30).contains(&d)),
            delay,
        ),
        Expected::contract(
            "Luna's mount cries out 20..=30 ticks after her death during luna_death",
            (true, true, true, true, delay),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-019: Meepo dies without speaking because his death rules ask which Meepo he is"]
fn meepo_cries_out_as_he_is_seen_to_die() {
    let mut body = BodyEar::open(hero_id("meepo"), false);
    body.step(30);
    body.ear.forget();
    body.cheat(Cheat::Suicide);
    body.step(90);
    let fell = times(&body.ear.heard, "BodyImpact_Common.Light");
    let lines = body
        .ear
        .heard
        .iter()
        .filter(|(_, sound)| sound.clip.starts_with("sounds/vo/meepo/meepo_death"))
        .count();
    expect(
        (fell, body.ear.peak > LOUD_FLOOR, lines),
        Expected::contract(
            "Meepo hits the ground aloud and speaks one death voice line",
            (1, true, 1),
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-009: Morphling attribute shift restarts his attack windup and replays preAttack"]
fn each_swing_of_a_shifting_morphling_is_seen_and_heard_to_begin_once() {
    let mut stage = BodyScreen::open(HeroId::MORPHLING, true);
    let foe = stage.spawn_foe(HeroId::AXE, [350, 0]);
    stage.cast("morphling_morph_str", Target::None);
    stage.ticks(6);
    stage.screen.order(Action::Attack(Target::Unit(foe)));
    stage.ticks(20);
    let shift = EffectId::from_key("modifier_morphling_morph_str").expect("morph_str modifier");
    let is_shifting = stage.own().effects.iter().any(|effect| effect.id == shift);
    stage.forget();
    let mut missiles = 0u32;
    for tick in 0..95 {
        if tick == 75 {
            stage.screen.order(Action::Stop);
        }
        stage.ticks(1);
        missiles = missiles.max(stage.screen.drawn("morphling_base_attack.vpcf"));
    }
    let begun = stage.heard_count("Hero_Morphling.preAttack");
    let thrown = stage.heard_count("Hero_Morphling.attack");
    expect(
        (
            is_shifting,
            stage.peak > LOUD_FLOOR,
            missiles > 0,
            thrown > 2,
            begun,
        ),
        Expected::contract(
            "shifting Morphling draws missiles aloud and plays preAttack exactly once per thrown attack",
            (true, true, true, true, thrown),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-024: Ogre Magi never shouts on a Multicast because multicast count is not passed to speech"]
fn an_ogre_shouts_at_a_multicast() {
    let mut stage = BodyScreen::open(hero_id("ogre_magi"), true);
    let foe = stage.spawn_foe(HeroId::AXE, [300, 0]);
    let mut seen_word = false;
    for _ in 0..10 {
        stage.forget();
        stage.cast("ogre_magi_fireblast", Target::Unit(foe));
        for _ in 0..60 {
            stage.ticks(1);
            if stage.screen.drawn("ogre_magi_multicast.vpcf") > 0 {
                seen_word = true;
            }
        }
        if seen_word || stage.heard_count("Hero_OgreMagi.Fireblast.Target") > 1 {
            break;
        }
    }
    stage.ticks(30);
    let shouts = stage.heard_prefix("ogre_magi_ogmag_ability_multi_hit");
    expect(
        (seen_word, stage.peak > LOUD_FLOOR, shouts > 0),
        Expected::contract(
            "Ogre Magi draws the Multicast banner and shouts aloud about it",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-021: footsteps on sequence-referenced run clips for Nyx Assassin and Omniknight are not cooked"]
fn nyx_assassin_and_omniknight_are_heard_to_walk() {
    let results = [
        ("nyx_assassin", "Hero_NyxAssassin.Footsteps"),
        ("omniknight", "Hero_Omniknight.Footsteps"),
    ]
    .map(|(hero, event)| {
        let mut body = BodyEar::open(hero_id(hero), false);
        let me = body.own().id;
        let from = body.own().pos;
        body.ear.forget();
        body.ear
            .order(Action::Move(from + Vec2::from_ints(-900, -300)));
        let mut ran = false;
        for _ in 0..50 {
            body.step(1);
            ran |= body.sequence(me).to_ascii_lowercase().contains("run");
        }
        let moved = body.own().pos != from;
        let steps = times(&body.ear.heard, event);
        (hero, moved, ran, body.ear.peak > LOUD_FLOOR, steps > 1)
    });
    expect(
        results,
        Expected::contract(
            "both Nyx Assassin and Omniknight run aloud with multiple footsteps",
            [
                ("nyx_assassin", true, true, true, true),
                ("omniknight", true, true, true, true),
            ],
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-038: Nyx Assassin plays Hero_NyxAssassin.Death (Sand King's cry) on death"]
fn nyx_assassin_dies_with_his_own_words_alone() {
    let mut body = BodyEar::open(hero_id("nyx_assassin"), false);
    body.ear.forget();
    body.cheat(Cheat::Suicide);
    body.step(45);
    let spoken = body.heard_prefix("nyx_assassin_nyx_death");
    let ground = times(&body.ear.heard, "BodyImpact_Common.Medium");
    let cry = times(&body.ear.heard, "Hero_NyxAssassin.Death");
    expect(
        (spoken, ground > 0, body.ear.peak > LOUD_FLOOR, cry),
        Expected::contract(
            "Nyx Assassin speaks his own death line and hits the ground without playing Hero_NyxAssassin.Death",
            (1, true, true, 0),
        ),
    );
}

fn back_and_forth_steps(body: &mut BodyEar, event: &str) -> (bool, usize) {
    let here = body.own().pos;
    body.ear.forget();
    for dx in [-400, 0] {
        body.ear.order(Action::Move(here + Vec2::from_ints(dx, 0)));
        body.step(35);
    }
    (body.ear.peak > LOUD_FLOOR, times(&body.ear.heard, event))
}

#[test]
#[ignore = "red: GD-G22-018: Terrorblade walks without playing Hero_Terrorblade.Footstep"]
fn terrorblade_is_heard_to_walk() {
    let mut body = BodyEar::open(hero_id("terrorblade"), true);
    let (_, steps) = back_and_forth_steps(&mut body, "Hero_Terrorblade.Footstep");
    expect(
        steps > 0,
        Expected::contract("Terrorblade plays footsteps over an 800-unit walk", true),
    );
}

#[test]
#[ignore = "red: GD-G22-019: grown Tiny walks without playing Hero_Tiny.Footsteps3"]
fn grown_tiny_walks_with_the_steps_of_his_size() {
    let mut body = BodyEar::open(hero_id("tiny"), true);
    let (_, grown) = back_and_forth_steps(&mut body, "Hero_Tiny.Footsteps3");
    let small = times(&body.ear.heard, "Hero_Tiny.Footsteps");
    expect(
        (grown > 0, grown, small),
        Expected::contract(
            "max-level Tiny walks with Hero_Tiny.Footsteps3",
            (true, grown, small),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-025: Terrorblade in Metamorphosis walks without Hero_Terrorblade.morph_Footstep"]
fn demon_form_is_heard_to_walk() {
    let mut body = BodyEar::open(hero_id("terrorblade"), true);
    body.cast("terrorblade_metamorphosis", Target::None);
    body.step(45);
    let (_, demon) = back_and_forth_steps(&mut body, "Hero_Terrorblade.morph_Footstep");
    let plain = times(&body.ear.heard, "Hero_Terrorblade.Footstep");
    expect(
        (demon > 0, demon, plain),
        Expected::contract(
            "Metamorphosis Terrorblade walks with Hero_Terrorblade.morph_Footstep",
            (true, demon, plain),
        ),
    );
}

#[test]
fn tidehunter_is_heard_to_walk() {
    let mut body = BodyEar::open(hero_id("tidehunter"), true);
    let (loud, steps) = back_and_forth_steps(&mut body, "Hero_Tidehunter.Footsteps");
    expect(
        (loud, steps > 1),
        Expected::contract(
            "Tidehunter walks aloud with multiple footsteps",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-039: Warlock's Golem dies without playing its warlock_golem_wargol_death voice line"]
fn a_golem_cries_out_as_it_dies() {
    let mut body = BodyEar::open(hero_id("warlock"), true);
    let place = body.own().pos + Vec2::from_ints(200, -100);
    body.cast("warlock_rain_of_chaos", Target::Pos(place));
    body.step(60);
    let golem = body
        .units()
        .into_iter()
        .find(|unit| {
            unit.template
                .and_then(|t| t.key())
                .is_some_and(|key| key.contains("warlock_golem"))
        })
        .expect("Warlock Golem spawned")
        .id;
    body.ear.forget();
    body.cheat(Cheat::Destroy {
        target: Target::Unit(golem),
    });
    body.step(40);
    let cries = body.heard_prefix("warlock_golem_wargol_death");
    expect(
        (body.ear.peak > LOUD_FLOOR, cries),
        Expected::contract(
            "Warlock's Golem speaks one warlock_golem_wargol_death line aloud when destroyed",
            (true, 1),
        ),
    );
}
