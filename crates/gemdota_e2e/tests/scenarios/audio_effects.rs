//! What a spell does to whom it strikes, from an order on a real server to the sound: the blow
//! itself, the effect that is put on, and the end of that.
use super::audio_loops::{Course, courses, run, try_each};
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

#[test]
fn a_spell_is_heard_as_it_strikes_and_as_its_effect_ends() {
    let struck = STRUCK.trim().lines().map(|line| {
        let words: Vec<&str> = line.splitn(3, ' ').collect();
        let [ticks, side, course] = words[..] else {
            panic!("{line}")
        };
        let course = courses(course).next().expect(line);
        (
            ticks.parse().expect(line),
            usize::from(side == "foe"),
            course,
        )
    });
    let struck: Vec<(u64, usize, Course)> = struck.collect();
    let unheard = try_each(&struck, |(ticks, listens, course)| {
        let (times, _) = run(course, *listens, *ticks);
        let unheard = times.into_iter().filter(|(_, times)| *times == 0);
        let unheard: Vec<_> = unheard.map(|(sound, _)| sound).collect();
        (!unheard.is_empty()).then_some(unheard)
    });
    expect(
        unheard,
        Expected::contract("each spell is heard where it does something", Vec::new()),
    );
}
