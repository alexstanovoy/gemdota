//! What a spell does to whom it strikes, from an order on a real server to the sound: the blow
//! itself, the effect that is put on, and the end of that.
use super::{
    audio_casts::{Aim, Duel},
    audio_loops::{Course, courses, run, try_each},
};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

/// For how many ticks to listen, and on whose side: a banished hero is shown to its own side alone.
/// Then a course as in the table of what lasts, and the sounds that no cast starts by itself.
const STRUCK: &str = "
500 own abaddon: 1 abaddon_aphotic_shield own: Hero_Abaddon.AphoticShield.Destroy
300 own arc_warden: 1 arc_warden_spark_wraith ground: Hero_ArcWarden.SparkWraith.Damage
200 own batrider: 1 batrider_flaming_lasso foe: Hero_Batrider.FlamingLasso.End
300 foe bex: 1 bex_howling_mass nobody, 60 bex_engorge nobody: \
    Hero_Bex.Engorge.Victim Hero_Bex.Engorge.Eject
120 own brewmaster: 1 brewmaster_cinder_brew ground: Hero_Brewmaster.CinderBrew.Target
1200 own clinkz+item_ultimate_scepter: 1 clinkz_burning_army ground: \
    Hero_Clinkz.Skeleton_Archer.Destroy
300 own crystal_maiden+item_aghanims_shard: 1 crystal_maiden_crystal_clone there: \
    Hero_Crystal.CrystalClone.Destroy
200 own dark_willow: 1 dark_willow_bedlam nobody: Hero_DarkWillow.WillOWisp.Damage
120 own dazzle: 1 dazzle_poison_touch foe: Hero_Dazzle.Poison_Tick
2000 own dragon_knight: 1 dragon_knight_elder_dragon_form nobody: \
    Hero_DragonKnight.ElderDragonForm.Revert
200 own earth_spirit+item_ultimate_scepter: 1 earth_spirit_petrify foe: \
    Hero_EarthSpirit.StoneRemnant.Destroy
120 own earth_spirit: 1 earth_spirit_boulder_smash foe: Hero_EarthSpirit.BoulderSmash.Damage
400 own earth_spirit: 1 earth_spirit_magnetize nobody: Hero_EarthSpirit.Magnetize.End
60 own faceless_void: 1 faceless_void_time_dilation nobody: Hero_FacelessVoid.TimeDilation.Target
300 own gyrocopter: 1 gyrocopter_homing_missile foe: Hero_Gyrocopter.HomingMissile.Destroy
120 own hoodwink+item_aghanims_shard: 1 hoodwink_hunters_boomerang foe: \
    Hero_Hoodwink.Boomerang.Target
200 own hoodwink: 1 hoodwink_scurry nobody: Hero_Hoodwink.Scurry.End
300 own hoodwink: 1 hoodwink_sharpshooter there: Hero_Hoodwink.Sharpshooter.Target
200 own invoker: 1 invoker_quas nobody, 7 invoker_wex nobody, 13 invoker_wex nobody, \
    19 invoker_invoke nobody, 30 invoker_tornado there: \
    Hero_Invoker.Tornado.LandDamage
90 own jakiro: 1 jakiro_dual_breath foe: Hero_Jakiro.DualBreath.Burn
200 own keeper_of_the_light: 1 keeper_of_the_light_illuminate there: \
    Hero_KeeperOfTheLight.Illuminate.Target
600 own lich+item_aghanims_shard: 1 lich_ice_spire ground: Hero_Lich.IceSpire.Destroy
60 own lion: 1 lion_impale foe: Hero_Lion.ImpaleHitTarget
60 own magnataur+item_ultimate_scepter: 1 magnataur_horn_toss nobody: Hero_Magnataur.HornToss.Target
90 own magnataur: 1 magnataur_skewer there: Hero_Magnataur.Skewer.Target
90 own mars: 1 mars_spear there: Hero_Mars.Spear.Target
200 own medusa: 1 medusa_stone_gaze nobody: Hero_Medusa.StoneGaze.Stun
200 own meepo+item_ultimate_scepter: 1 meepo_petrify nobody: Hero_Meepo.Petrify.End
90 own muerta: 1 muerta_dead_shot foe: Hero_Muerta.DeadShot.Damage
400 own muerta: 1 muerta_pierce_the_veil nobody: Hero_Muerta.PierceTheVeil.End
400 own night_stalker: 1 night_stalker_crippling_fear nobody: Hero_Nightstalker.Trickling_Fear_end
200 foe obsidian_destroyer: 1 obsidian_destroyer_astral_imprisonment foe: \
    Hero_ObsidianDestroyer.AstralImprisonment.End
200 own ogre_magi+item_aghanims_shard: 1 ogre_magi_smash own: Hero_OgreMagi.FireShield.Damage
200 own pangolier+item_aghanims_shard: 1 pangolier_rollup nobody: Hero_Pangolier.Rollup.Stop
90 own puck: 1 puck_illusory_orb there: Hero_Puck.IIllusory_Orb_Damage
400 own rattletrap+item_aghanims_shard: 1 rattletrap_jetpack nobody: Hero_Rattletrap.JetPack.Stop
900 own rattletrap+item_ultimate_scepter: 1 rattletrap_overclocking nobody: \
    Hero_Rattletrap.Overclock.Stun
90 own rattletrap: 1 rattletrap_hookshot there: Hero_Rattletrap.Hookshot.Retract
300 own ringmaster: 1 ringmaster_the_box own: Hero_RingMaster.Box.Destroy
120 own rubick: 1 rubick_telekinesis foe: Hero_Rubick.Telekinesis.Target.Land
400 own shadow_demon: 1 shadow_demon_demonic_purge foe: Hero_ShadowDemon.DemonicPurge.Damage
200 foe shadow_demon: 1 shadow_demon_disruption foe: Hero_ShadowDemon.Disruption.End
200 own slark: 1 slark_pounce nobody: Hero_Slark.Pounce.Leash Hero_Slark.Pounce.End
90 own sniper+item_aghanims_shard: 1 sniper_concussive_grenade there: \
    Hero_Sniper.ConcussiveGrenade.Target
60 own tidehunter: 1 tidehunter_ravage nobody: Hero_Tidehunter.RavageDamage
200 own tiny+item_ultimate_scepter: 1 tiny_tree_channel there: Hero_Tiny.TreeChannel.Target
120 own treant: 1 treant_overgrowth nobody: Hero_Treant.Overgrowth.Target
60 own troll_warlord: 1 troll_warlord_whirling_axes_ranged foe: \
    Hero_TrollWarlord.WhirlingAxes.Target
1400 own undying: 1 undying_flesh_golem nobody: Hero_Undying.FleshGolem.End
60 own venomancer: 1 venomancer_venomous_gale there: Hero_Venomancer.VenomousGaleImpact
500 own void_spirit: 1 void_spirit_resonant_pulse nobody: Hero_VoidSpirit.Pulse.Destroy
90 own weaver: 1 weaver_the_swarm there: Hero_Weaver.SwarmAttach
60 own witch_doctor: 1 witch_doctor_paralyzing_cask foe: Hero_WitchDoctor.Paralyzing_Cask_Bounce
";

/// For how many ticks to listen, as who, and to what.
type Struck = (u64, usize, Course);

fn read(line: &'static str) -> Struck {
    let words: Vec<&str> = line.splitn(3, ' ').collect();
    let [ticks, side, course] = words[..] else {
        panic!("{line}")
    };
    let course = courses(course).next().expect(line);
    let listens = usize::from(side == "foe");
    (ticks.parse().expect(line), listens, course)
}

/// What of it was never heard.
fn unheard((ticks, listens, course): &Struck) -> Vec<&'static str> {
    let (times, _) = run(course, *listens, *ticks);
    let unheard = times.into_iter().filter(|(_, times)| *times == 0);
    unheard.map(|(sound, _)| sound).collect()
}

#[test]
fn a_spell_is_heard_as_it_strikes_and_as_its_effect_ends() {
    let struck: Vec<Struck> = STRUCK.trim().lines().map(read).collect();
    let silent = try_each(&struck, |row| {
        Some(unheard(row)).filter(|row| !row.is_empty())
    });
    expect(
        silent,
        Expected::contract("each spell is heard where it does something", Vec::new()),
    );
}

/// A line of the table that is a test of its own, for it has a mark of its own.
#[track_caller]
fn struck(line: &'static str) {
    expect(
        unheard(&read(line)),
        Expected::contract("the spell is heard where it does something", Vec::new()),
    );
}

/// Multiple lines that belong to one red issue, checked together without GPU rendering.
#[track_caller]
fn struck_all(lines: &[&'static str]) {
    let silent: Vec<&'static str> = lines.iter().flat_map(|line| unheard(&read(line))).collect();
    expect(
        silent,
        Expected::contract("each spell is heard where it does something", Vec::new()),
    );
}

#[test]
#[ignore = "red: GD-G06-014: Carrion Swarm strikes without playing CarrionSwarm.Damage"]
fn a_carrion_swarm_is_heard_to_strike() {
    struck(
        "60 own death_prophet: 1 death_prophet_carrion_swarm there: Hero_DeathProphet.CarrionSwarm.Damage",
    );
}

#[test]
#[ignore = "red: GD-G06-025: nothing starts the sound of a Static Storm that ends"]
fn a_static_storm_is_heard_to_end() {
    struck("400 own disruptor: 1 disruptor_static_storm there: Hero_Disruptor.StaticStorm.End");
}

#[test]
#[ignore = "red: GD-G06-009: Disruptor innate knockback from Kinetic Fence plays no sound"]
fn a_repulsion_is_heard_as_it_knocks_back() {
    struck(
        "90 own disruptor+item_aghanims_shard: 1 disruptor_kinetic_fence there: Hero_Disruptor.Innate.Knockback",
    );
}

#[test]
#[ignore = "red: GD-G06-028: nothing starts the sound of a Kinetic Field that ends"]
fn a_kinetic_field_is_heard_to_end() {
    struck("300 own disruptor: 1 disruptor_kinetic_field there: Hero_Disruptor.KineticField.End");
}

#[test]
#[ignore = "red: GD-G06-035: nothing starts General.MorphOut when a hex ends"]
fn a_hex_is_heard_to_end() {
    struck_all(&[
        "200 own drow_ranger: 1 item_sheepstick foe: General.MorphOut",
        "200 own lion: 1 lion_voodoo foe: General.MorphOut",
        "200 own shadow_shaman: 1 shadow_shaman_voodoo foe: General.MorphOut",
    ]);
}

#[test]
#[ignore = "red: GD-G07-008: smashing a Stone Remnant plays no BoulderSmash.Target sound"]
fn a_stone_that_is_smashed_is_heard() {
    struck(
        "120 own earth_spirit: 1 earth_spirit_stone_caller ground, 30 earth_spirit_boulder_smash there: Hero_EarthSpirit.BoulderSmash.Target",
    );
}

#[test]
#[ignore = "red: GD-G07-024: Rolling Boulder omits its Damage, Target, and Destroy sounds"]
fn a_boulder_is_heard_to_strike_and_to_burst() {
    struck(
        "90 own earth_spirit: 1 earth_spirit_rolling_boulder there: Hero_EarthSpirit.RollingBoulder.Damage Hero_EarthSpirit.RollingBoulder.Target Hero_EarthSpirit.RollingBoulder.Destroy",
    );
}

#[test]
#[ignore = "red: GD-G07-026: Magnetize ticks and remnant refresh sounds are silent"]
fn a_magnetized_enemy_is_heard_to_be_torn_at() {
    struck(
        "180 own earth_spirit: 1 earth_spirit_magnetize nobody, 30 earth_spirit_stone_caller there: Hero_EarthSpirit.Magnetize.Target.Tick Hero_EarthSpirit.Magnetize.StoneBolt Hero_EarthSpirit.Magnetize.Debris",
    );
}

#[test]
#[ignore = "red: GD-G07-022: nothing starts the sound of a Fissure that crumbles"]
fn a_fissure_is_heard_to_crumble() {
    struck("600 own earthshaker: 1 earthshaker_fissure there: Hero_EarthShaker.FissureDestroy");
}

#[test]
#[ignore = "red: GD-G07-004: Echo Stomp comes down without playing Hero_ElderTitan.EchoStomp"]
fn an_echo_stomp_is_heard_as_it_comes_down() {
    struck("120 own elder_titan: 1 elder_titan_echo_stomp nobody: Hero_ElderTitan.EchoStomp");
}

#[test]
#[ignore = "red: GD-G07-020: Earth Splitter closes without playing EarthSplitter.Destroy"]
fn the_split_earth_is_heard_to_close() {
    struck(
        "200 own elder_titan: 1 elder_titan_earth_splitter there: Hero_ElderTitan.EarthSplitter.Destroy",
    );
}

#[test]
#[ignore = "red: GD-G07-028: Impetus lands without playing ImpetusDamage"]
fn an_impetus_is_heard_to_go_in() {
    struck("60 own enchantress: 1 enchantress_impetus foe: Hero_Enchantress.ImpetusDamage");
}

#[test]
#[ignore = "red: GD-G08-029a: Stroke of Fate hits without playing DarkArtistry.Damage"]
fn grimstroke_stroke_is_heard_to_hit() {
    struck(
        "60 own grimstroke: 1 grimstroke_dark_artistry there: Hero_Grimstroke.DarkArtistry.Damage",
    );
}

#[test]
#[ignore = "red: GD-G08-029b: Ink Swell omits its Damage, Target, and Stun sounds"]
fn grimstroke_swell_is_heard_to_burn_and_to_burst() {
    struck(
        "150 own grimstroke: 1 grimstroke_spirit_walk own: Hero_Grimstroke.InkSwell.Damage Hero_Grimstroke.InkSwell.Target Hero_Grimstroke.InkSwell.Stun",
    );
}

#[test]
#[ignore = "red: GD-G08-029c: Phantom's Embrace and Soulbind omit Attach, Damage, Returned, Partner, and Leash sounds"]
fn grimstroke_phantom_and_chain_are_heard_to_take_hold() {
    let sounds = [
        "Hero_Grimstroke.SoulChain.Partner",
        "Hero_Grimstroke.SoulChain.Leash",
        "Hero_Grimstroke.InkCreature.Attach",
        "Hero_Grimstroke.InkCreature.Damage",
        "Hero_Grimstroke.InkCreature.Returned",
    ];
    let mut duel = Duel::with_sounds(
        HeroId::GRIMSTROKE,
        &["grimstroke_soul_chain", "grimstroke_ink_creature"],
        &sounds,
    );
    duel.summon_foe(HeroId::LION, [350, 200]);
    let ((started, _), _) = duel.listen(
        0,
        300,
        &[
            (1, "grimstroke_soul_chain", Aim::Foe),
            (10, "grimstroke_ink_creature", Aim::Foe),
        ],
    );
    let silent: Vec<&str> = sounds
        .into_iter()
        .filter(|event| !started.iter().any(|s| s.as_str() == *event))
        .collect();
    expect(
        silent,
        Expected::contract(
            "Soulbind and Phantom's Embrace sound as they take hold, deal damage, and return",
            Vec::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-028a: Homing Missile launch and Call Down strikes are silent"]
fn gyrocopter_launch_and_strikes_are_heard() {
    let missile = "Hero_Gyrocopter.HomingMissile";
    let call_down = "Hero_Gyrocopter.CallDown.Damage";
    let mut duel = Duel::with_sounds(
        HeroId::GYROCOPTER,
        &["gyrocopter_homing_missile", "gyrocopter_call_down"],
        &[missile, call_down],
    );
    let ((started, _), _) = duel.listen(
        0,
        180,
        &[
            (1, "gyrocopter_homing_missile", Aim::Foe),
            (20, "gyrocopter_call_down", Aim::There),
        ],
    );
    let count = |name: &str| started.iter().filter(|s| s.as_str() == name).count();
    expect(
        [count(missile), count(call_down)],
        Expected::contract(
            "Homing Missile launch and all three Call Down impacts are heard",
            [1, 3],
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-032: Wrath of Nature strikes without playing WrathOfNature_Damage"]
fn furion_wrath_is_heard_to_strike() {
    struck("90 own furion: 1 furion_wrath_of_nature foe: Hero_Furion.WrathOfNature_Damage");
}

#[test]
#[ignore = "red: GD-G08-031: Sprout plants trees without playing Tree.GrowBack"]
fn furion_sprout_is_heard_to_plant_its_trees() {
    struck("60 own furion: 1 furion_sprout foe: Tree.GrowBack");
}

#[test]
#[ignore = "red: GD-G08-033: Smoke of Deceit breaks without playing SmokeOfDeceit.End"]
fn smoke_is_heard_to_break_near_a_foe() {
    struck("90 own axe: 1 item_smoke_of_deceit nobody: DOTA_Item.SmokeOfDeceit.End");
}

#[test]
#[ignore = "red: GD-G09-012: full-channel Sharpshooter release omits its Cast and Projectile sounds"]
fn hoodwink_sharpshooter_that_goes_off_by_itself_sounds_like_any_other() {
    struck(
        "300 own hoodwink: 1 hoodwink_sharpshooter there: Hero_Hoodwink.Sharpshooter.Target Hero_Hoodwink.Sharpshooter.Cast Hero_Hoodwink.Sharpshooter.Projectile",
    );
}

#[test]
#[ignore = "red: GD-G09-031: Acorn Shot omits its Bounce and Slow sounds"]
fn hoodwink_acorn_is_heard_to_bounce_and_to_slow() {
    let sounds = [
        "Hero_Hoodwink.AcornShot.Bounce",
        "Hero_Hoodwink.AcornShot.Slow",
    ];
    let mut duel = Duel::with_sounds(HeroId::HOODWINK, &["hoodwink_acorn_shot"], &sounds);
    duel.summon_foe(HeroId::LION, [400, 150]);
    let ((started, _), _) = duel.listen(0, 120, &[(1, "hoodwink_acorn_shot", Aim::Foe)]);
    let silent: Vec<&str> = sounds
        .into_iter()
        .filter(|event| !started.iter().any(|s| s.as_str() == *event))
        .collect();
    expect(
        silent,
        Expected::contract("Acorn Shot plays Bounce and Slow", Vec::new()),
    );
}

#[test]
#[ignore = "red: GD-G09-033: Hunter's Boomerang omits Slow and Return sounds"]
fn hoodwink_boomerang_marks_whom_it_strikes_and_is_heard_to_return() {
    struck(
        "120 own hoodwink+item_aghanims_shard: 1 hoodwink_hunters_boomerang foe: Hero_Hoodwink.Boomerang.Target Hero_Hoodwink.Boomerang.Slow Hero_Hoodwink.Boomerang.Return",
    );
}

#[test]
#[ignore = "red: GD-G09-007: Life Break lands without playing Life_Break.Impact"]
fn huskar_life_break_is_heard_as_it_lands() {
    struck("60 own huskar: 1 huskar_life_break foe: Hero_Huskar.Life_Break.Impact");
}

#[test]
#[ignore = "red: GD-G09-034: Ice Wall slows foes without playing IceWall.Slow"]
fn invoker_ice_wall_crackles_on_those_it_slows() {
    struck(
        "200 own invoker: 1 invoker_quas nobody, 7 invoker_quas nobody, 13 invoker_exort nobody, 19 invoker_invoke nobody, 30 invoker_ice_wall nobody: Hero_Invoker.IceWall.Slow",
    );
}

#[test]
#[ignore = "red: GD-G10-009: Switch Discipline omits SwitchWeapon.Sai and SwitchWeapon.Katana"]
fn a_change_of_weapons_is_heard_both_ways() {
    struck(
        "60 own kez: 1 kez_switch_weapons nobody, 30 kez_switch_weapons nobody: Hero_Kez.SwitchWeapon.Sai Hero_Kez.SwitchWeapon.Katana",
    );
}

#[test]
#[ignore = "red: GD-G10-018: Will-O-Wisp, Frogstomp, Grappling Claw, and Falcon Rush omit post-cast impact and aura sounds"]
fn spells_are_heard_as_they_strike_and_not_only_as_they_are_cast() {
    struck_all(&[
        "300 own keeper_of_the_light+item_ultimate_scepter: 1 keeper_of_the_light_will_o_wisp there: Hero_KeeperOfTheLight.Wisp.Active Hero_KeeperOfTheLight.Wisp.Aura",
        "120 own largo: 1 largo_frogstomp there: Hero_Largo.Frogstomp.Stun",
        "90 own kez: 1 kez_grappling_claw foe: Hero_Kez.GrapplingClaw.Katana.Target",
        "150 own kez: 1 kez_switch_weapons nobody, 30 kez_falcon_rush nobody, 40 attack foe: Hero_Kez.FalconRush.Sai.Rush Hero_Kez.FalconRush.Sai.Target",
    ]);
}

#[test]
#[ignore = "red: GD-G16-036: Blur breaks without playing Blur.Break"]
fn blur_is_heard_to_break() {
    struck(
        "250 own phantom_assassin: 1 phantom_assassin_blur nobody, 40 attack foe: Hero_PhantomAssassin.Blur.Break",
    );
}

#[test]
#[ignore = "red: GD-G16-037: Lucky Shot procs without playing LuckyShot.Proc"]
fn lucky_shot_is_seen_and_heard() {
    struck("900 own pangolier+pangolier_lucky_shot: 1 attack foe: Hero_Pangolier.LuckyShot.Proc");
}

#[test]
#[ignore = "red: GD-G16-039b: Shield Crash lands without playing TailThump and TailThump.Shield"]
fn shield_crash_is_heard_to_land() {
    struck(
        "60 own pangolier: 1 pangolier_shield_crash nobody: Hero_Pangolier.TailThump Hero_Pangolier.TailThump.Shield",
    );
}

#[test]
#[ignore = "red: GD-G16-002: Icarus Dive ends without playing IcarusDive.Stop"]
fn icarus_dive_is_heard_to_end() {
    struck("150 own phoenix: 1 phoenix_icarus_dive there: Hero_Phoenix.IcarusDive.Stop");
}

#[test]
#[ignore = "red: GD-G17-004: Rocket Flare explodes without playing Rocket_Flare.Explode"]
fn rattletrap_rocket_flare_is_heard_as_it_flies_and_as_it_blows_up() {
    struck(
        "120 own rattletrap: 1 rattletrap_rocket_flare ground: Hero_Rattletrap.Rocket_Flare.Explode",
    );
}

#[test]
#[ignore = "red: GD-G17-005: Hookshot omits Hookshot.Impact and Hookshot.Damage"]
fn rattletrap_hookshot_is_heard_as_it_strikes_and_as_he_lands() {
    struck(
        "90 own rattletrap: 1 rattletrap_hookshot there: Hero_Rattletrap.Hookshot.Impact Hero_Rattletrap.Hookshot.Damage",
    );
}

#[test]
#[ignore = "red: GD-G17-008: Shard Blink omits Blink_in.Shard and Blink_out.Shard"]
fn queen_of_pain_blinks_with_the_sounds_of_the_shard() {
    let with_shard = unheard(&read(
        "60 own queenofpain+item_aghanims_shard: 1 queenofpain_blink there: Hero_QueenOfPain.Blink_in.Shard Hero_QueenOfPain.Blink_out.Shard",
    ));
    let (without_shard, _) = run(
        &read("60 own queenofpain: 1 queenofpain_blink there: Hero_QueenOfPain.Blink_in.Shard Hero_QueenOfPain.Blink_out.Shard").2,
        0,
        60,
    );
    let spurious: Vec<&str> = without_shard
        .into_iter()
        .filter(|(_, times)| *times > 0)
        .map(|(sound, _)| sound)
        .collect();
    expect(
        (with_shard, spurious),
        Expected::contract(
            "Queen of Pain Blink plays its Shard cues with the Shard and neither without it",
            (Vec::new(), Vec::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-037: Phase Shift with Shard shoots without emitting Hero_Puck.Attack"]
fn puck_is_heard_to_shoot_out_of_a_phase_shift_with_the_shard() {
    struck("60 own puck+item_aghanims_shard: 1 puck_phase_shift nobody: Hero_Puck.Attack");
}

#[test]
#[ignore = "red: GD-G18-013: Epicenter pulses quake without playing Ability.SandKing_Epicenter"]
fn sand_king_epicenter_is_heard_to_quake() {
    struck("150 own sand_king: 1 sandking_epicenter nobody: Ability.SandKing_Epicenter");
}

#[test]
#[ignore = "red: GD-G18-002: Plasma Field strikes foes without playing PlasmaFieldImpact"]
fn razor_plasma_field_is_heard_to_strike_whom_it_passes() {
    struck("120 own razor: 1 razor_plasma_field nobody: Ability.PlasmaFieldImpact");
}

#[test]
#[ignore = "red: GD-G18-006: Tame the Beasts omits Whip.Cast and Whip.Target"]
fn ringmaster_whip_is_heard_to_strike() {
    struck(
        "120 own ringmaster: 1 ringmaster_tame_the_beasts ground: Hero_Ringmaster.Whip.Cast Hero_Ringmaster.Whip.Target",
    );
}

#[test]
#[ignore = "red: GD-G18-008: Wheel of Wonder omits Deploy, Target, and Destroy sounds"]
fn ringmaster_wheel_is_heard_to_land_and_to_burst() {
    struck(
        "240 own ringmaster: 1 ringmaster_wheel ground: Hero_RingMaster.TheWheel.Deploy Hero_RingMaster.TheWheel.Target Hero_RingMaster.TheWheel.Destroy",
    );
}

#[test]
#[ignore = "red: GD-G18-010: Impalement Arts hits without playing Impalement.Target.Hero"]
fn ringmaster_dagger_is_heard_to_hit() {
    struck(
        "120 own ringmaster: 1 ringmaster_impalement there: Hero_RingMaster.Impalement.Target.Hero",
    );
}

#[test]
#[ignore = "red: GD-G18-019: Impalement Arts bleeds without playing Impalement.Stab"]
fn ringmaster_dagger_is_heard_to_stab_while_it_sticks() {
    struck("120 own ringmaster: 1 ringmaster_impalement there: Hero_RingMaster.Impalement.Stab");
}

#[test]
#[ignore = "red: GD-G19-002: Arcane Curse lands without playing Curse.Impact"]
fn arcane_curse_is_heard_as_it_lands() {
    struck("60 own silencer: 1 silencer_curse_of_the_silent ground: Hero_Silencer.Curse.Impact");
}

#[test]
#[ignore = "red: GD-G19-003: Last Word detonates without playing LastWord.Damage"]
fn last_word_is_heard_as_it_goes_off() {
    struck("250 own silencer: 1 silencer_last_word foe: Hero_Silencer.LastWord.Damage");
}

#[test]
#[ignore = "red: GD-G19-004: Glaives of Wisdom lands without playing GlaivesOfWisdom.Damage"]
fn a_glaive_of_wisdom_is_heard_as_it_lands() {
    struck(
        "120 own silencer: 1 silencer_glaives_of_wisdom foe: Hero_Silencer.GlaivesOfWisdom.Damage",
    );
}

#[test]
#[ignore = "red: GD-G19-005: Shadow Poison hits without playing ShadowPoison.Impact"]
fn shadow_poison_is_heard_as_it_strikes() {
    struck(
        "60 own shadow_demon: 1 shadow_demon_shadow_poison there: Hero_ShadowDemon.ShadowPoison.Impact",
    );
}

#[test]
#[ignore = "red: GD-G19-006: Whirling Death strikes without playing WhirlingDeath.Damage"]
fn whirling_death_is_heard_as_it_strikes() {
    struck("60 own shredder: 1 shredder_whirling_death nobody: Hero_Shredder.WhirlingDeath.Damage");
}

#[test]
#[ignore = "red: GD-G19-008: Chakram cuts foes without playing Chakram.Target"]
fn a_chakram_is_heard_to_cut_whom_it_meets() {
    struck("90 own shredder: 1 shredder_chakram there: Hero_Shredder.Chakram.Target");
}

#[test]
#[ignore = "red: GD-G19-042: Hex transforms its target without playing General.MorphIn"]
fn whom_a_hex_turns_is_heard_to_change() {
    struck("60 own shadow_shaman: 5 shadow_shaman_voodoo foe: General.MorphIn");
}

#[test]
#[ignore = "red: GD-G19-036: Scepter Reactive Armor detonates without playing Hero_Shredder.Bomb"]
fn the_bomb_of_timbersaw_is_heard_to_go_off() {
    struck(
        "400 own shredder+item_ultimate_scepter: 1 shredder_reactive_armor nobody: Hero_Shredder.Bomb",
    );
}

#[test]
#[ignore = "red: GD-G20-007: Bash of the Deep procs without playing Hero_Slardar.Bash"]
fn a_bash_of_slardar_is_seen_and_heard() {
    struck("600 own slardar+slardar_bash: 1 attack foe: Hero_Slardar.Bash");
}

#[test]
#[ignore = "red: GD-G20-010: Saltwater Shiv omits PreAttack and Target sounds"]
fn saltwater_shiv_sounds_on_whom_it_cuts() {
    struck(
        "120 own slark: 1 slark_saltwater_shiv foe: Hero_Slark.SaltwaterShiv.PreAttack Hero_Slark.SaltwaterShiv.Target",
    );
}

#[test]
#[ignore = "red: GD-G20-021: Scatterblast hits without playing Shotgun.Target"]
fn a_scatterblast_sounds_on_whom_it_strikes() {
    struck("60 own snapfire: 1 snapfire_scatterblast there: Hero_Snapfire.Shotgun.Target");
}

#[test]
#[ignore = "red: GD-G20-008: Concussive Grenade explodes without playing Hero_Sniper.ConcussiveGrenade"]
fn a_concussive_grenade_is_heard_to_blow_up() {
    struck(
        "90 own sniper+item_aghanims_shard: 1 sniper_concussive_grenade there: Hero_Sniper.ConcussiveGrenade",
    );
}

#[test]
#[ignore = "red: GD-G21-004: Greater Bash procs without playing Hero_Spirit_Breaker.GreaterBash"]
fn greater_bash_is_heard_whenever_its_burst_is_drawn() {
    struck(
        "200 own spirit_breaker+spirit_breaker_greater_bash: 1 spirit_breaker_charge_of_darkness foe: Hero_Spirit_Breaker.GreaterBash",
    );
}

#[test]
#[ignore = "red: GD-G21-007: Charge of Darkness lands without playing Charge.Impact"]
fn charge_of_darkness_lands_with_its_own_impact() {
    struck(
        "200 own spirit_breaker+spirit_breaker_greater_bash: 1 spirit_breaker_charge_of_darkness foe: Hero_Spirit_Breaker.Charge.Impact",
    );
}

#[test]
#[ignore = "red: GD-G21-008: Overload discharges without playing Hero_StormSpirit.Overload"]
fn overload_is_heard_as_its_discharge_is_drawn() {
    struck(
        "90 own storm_spirit+storm_spirit_overload: 1 storm_spirit_static_remnant nobody, 10 attack foe: Hero_StormSpirit.Overload",
    );
}

#[test]
#[ignore = "red: GD-G21-010: Blast Off lands without playing Hero_Techies.Suicide"]
fn blast_off_lands_with_its_blast() {
    struck("120 own techies: 1 techies_suicide there: Hero_Techies.Suicide");
}

#[test]
#[ignore = "red: GD-G21-018: Proximity Mine detonates without playing RemoteMine.Detonate"]
fn proximity_mine_is_heard_to_go_off() {
    struck("200 own techies: 1 techies_land_mines there: Hero_Techies.RemoteMine.Detonate");
}

#[test]
#[ignore = "red: GD-G21-019: Desolate procs without playing Hero_Spectre.Desolate"]
fn desolate_is_heard_as_it_is_drawn() {
    struck("90 own spectre+spectre_desolate: 1 attack foe: Hero_Spectre.Desolate");
}

#[test]
#[ignore = "red: GD-G22-008: Refraction bonus damage attacks without playing Refraction.Damage"]
fn refraction_is_heard_in_the_blows_it_strengthens() {
    struck(
        "120 own templar_assassin: 1 templar_assassin_refraction nobody, 10 attack foe: Hero_TemplarAssassin.Refraction.Damage",
    );
}

#[test]
#[ignore = "red: GD-G22-011: Scepter Gush wave omits its AghsProjectile roar and GushImpact splash"]
fn scepter_gush_roars_and_splashes() {
    struck(
        "90 own tidehunter+item_ultimate_scepter: 1 tidehunter_gush there: Ability.GushImpact Hero_Tidehunter.Gush.AghsProjectile",
    );
}

#[test]
#[ignore = "red: GD-G22-015: Toss lands without playing Ability.TossImpact"]
fn tossed_hero_lands_with_a_thud() {
    struck("120 own tiny: 1 tiny_toss foe: Ability.TossImpact");
}

#[test]
#[ignore = "red: GD-G23-013: surviving Supernova omits Hero_Phoenix.SuperNova.Explode"]
fn a_supernova_that_survives_is_seen_and_heard_to_burst() {
    struck(
        "300 own phoenix: 1 phoenix_supernova nobody: Hero_Phoenix.SuperNova.Begin Hero_Phoenix.SuperNova.Explode",
    );
}

#[test]
#[ignore = "red: GD-G23-018: Nature's Grasp omits NaturesGrasp.Spawn and NaturesGrasp.Damage"]
fn natures_grasp_is_heard_where_it_grows_and_hurts() {
    struck(
        "200 own treant: 1 treant_natures_grasp there: Hero_Treant.NaturesGrasp.Spawn Hero_Treant.NaturesGrasp.Damage",
    );
}

#[test]
#[ignore = "red: GD-G24-005: Viper Strike hits without playing hero_viper.viperStrikeImpact"]
fn viper_strike_is_heard_to_hit_as_it_is_seen_to() {
    struck("60 own viper: 1 viper_viper_strike foe: hero_viper.viperStrikeImpact");
}

#[test]
#[ignore = "red: GD-G24-031: Noxious Plague ticks without playing NoxiousPlague.Damage"]
fn each_bite_of_the_plague_is_heard() {
    struck(
        "120 own venomancer: 1 venomancer_noxious_plague foe: Hero_Venomancer.NoxiousPlague.Damage",
    );
}

#[test]
#[ignore = "red: GD-G24-032: Nethertoxin omits its splash and burn sounds"]
fn nethertoxin_is_heard_to_splash_and_to_burn() {
    struck(
        "120 own viper: 1 viper_nethertoxin there: Hero_Viper.NetherToxin Hero_Viper.NetherToxin.Damage",
    );
}

#[test]
#[ignore = "red: GD-G24-033: Poison Attack hits without playing hero_viper.PoisonAttack.Target"]
fn a_poison_attack_is_heard_as_it_leaves_and_as_it_hits() {
    struck("60 own viper: 1 viper_poison_attack foe: hero_viper.PoisonAttack.Target");
}

#[test]
#[ignore = "red: GD-G24-036: Dissimilate emergence omits Dissimilate.TeleportIn"]
fn dissimilate_is_heard_at_every_portal_and_as_he_comes_out() {
    struck(
        "90 own void_spirit: 1 void_spirit_dissimilate nobody: Hero_VoidSpirit.Dissimilate.TeleportIn",
    );
}

#[test]
#[ignore = "red: GD-G25-008a: Spirits hit foes without playing Spirits.Target"]
fn the_spirits_of_io_are_heard_as_they_strike() {
    struck(
        "300 own wisp: 1 wisp_spirits nobody, 60 wisp_spirits_in nobody: Hero_Wisp.Spirits.Target",
    );
}

#[test]
#[ignore = "red: GD-G25-008b: Relocate departs without playing Hero_Wisp.TeleportOut"]
fn io_is_heard_to_teleport_as_it_relocates() {
    struck("200 own wisp: 1 wisp_relocate there: Hero_Wisp.TeleportOut");
}

#[test]
#[ignore = "red: GD-G25-010a: Arc Lightning strikes without playing ArcLightning.Target"]
fn an_arc_lightning_is_seen_and_heard_where_it_strikes() {
    struck("60 own zuus: 1 zuus_arc_lightning foe: Hero_Zuus.ArcLightning.Target");
}

#[test]
#[ignore = "red: GD-G25-010b: Thundergod's Wrath strikes without playing GodsWrath.Target"]
fn the_wrath_of_zeus_is_seen_and_heard_on_each_enemy() {
    struck("60 own zuus: 1 zuus_thundergods_wrath nobody: Hero_Zuus.GodsWrath.Target");
}

#[test]
#[ignore = "red: GD-G25-012: Powershot hits without playing Hero_Windrunner.PowershotDamage"]
fn a_powershot_is_seen_and_heard_on_whoever_it_goes_through() {
    struck("120 own windrunner: 1 windrunner_powershot there: Hero_Windrunner.PowershotDamage");
}
