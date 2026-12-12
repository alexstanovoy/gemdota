# Cast lookup audit · build 6997

For Spirit Bear Fetch the declaring hero supplies the script. The bear's own slot and model supply the matching activity. Dark Troll Raise Dead resolves the same way. Select these only on their disclosed acting rigs.

| 1,310 merged hero definitions | Plain | Requires tags | Absent on declaring body | Explicitly disabled | Unspecified |
|---|---:|---:|---:|---:|---:|
| Local cast | 622 | 8 | 130 | 76 | 474 |
| Effective cast | 625 | 10 | 130 | 86 | 459 |
| Local channel | 6 | 1 | 5 | 0 | 1,298 |
| Effective channel | 7 | 1 | 5 | 0 | 1,297 |

Fifteen local omissions inherit via `_base`. Three also inherit DEFAULT placement and one inherits a channel. An explicit `ACT_INVALID` suppresses that stage. Missing and disabled stay distinct.

## The original 130

| Installed evidence | Rows | Handling |
|---|---:|---|
| Passive without an active execution mode | 52 | No ordinary windup in this default declaration. An upgraded action can require a separate binding. |
| ATTACK and AUTOCAST | 9 | Only a disclosed swing goes to attack playback. A toggle never starts a swing. |
| Matching activity on a directly assigned unit | 2 | Bind by the acting slot and resolve on its own rig. |
| No verified link | 67 | Retain the unresolved token. No substitution by name, suffix or nearby ability. |

All 130 have explicit local values. None has a same-name global definition or declared parent supplying a replacement. `ability_base` defines no cast animation. No exact match emerged from case-folding, raw ANIM activities, clip or sequence names. No base body lists a nonempty referenced animation group, sequence group or animation include model.

The remaining 67 affect 44 declaring heroes. The install check followed inherited DOTAUnits ability slots, other enabled hero slots and base-form default wearables. It checked 208 distinct wearable paths and 329 ability/model pairs including the remaining directly assigned trap. No requested activity matched. Six entries specify a gesture slot. Of 28 immediate declarations, 25 have a zero first-level point. Neither timing nor placement proves what plays.

## References requiring client evidence

Grouped by local behavior and declared activity. Immediate takes precedence for grouping. This is diagnostic output only. The runtime reads the install.

### Immediate (28)

- `ACT_DOTA_CAST_ABILITY_1` — `gyrocopter_rocket_barrage`, `life_stealer_rage`, `life_stealer_unfettered`, `medusa_split_shot`, `pudge_eject`, `razor_plasma_field`, `slardar_sprint`, `templar_assassin_refraction`, `templar_assassin_self_trap`
- `ACT_DOTA_CAST_ABILITY_2` — `alchemist_unstable_concoction`, `luna_lunar_orbit`, `necrolyte_ghost_shroud`, `pudge_flesh_heap`, `tidehunter_kraken_shell`, `weaver_shukuchi`
- `ACT_DOTA_CAST_ABILITY_3` — `chaos_knight_armageddons_flank`, `chaos_knight_armageddons_flank_end`, `clinkz_wind_walk`, `gyrocopter_flak_cannon`, `hoodwink_scurry`, `luna_lunar_grace`, `meepo_megameepo`, `phantom_lancer_phantom_edge`, `windrunner_windrun`
- `ACT_DOTA_CAST_ABILITY_4` — `undying_flesh_golem`
- `ACT_DOTA_CAST_ABILITY_6` — `nyx_assassin_vendetta`
- `ACT_DOTA_CAST_ABILITY_7` — `hoodwink_sharpshooter_release`, `primal_beast_onslaught_release`

### Toggle (3)

- `ACT_DOTA_CAST_ABILITY_2` — `pudge_rot`, `witch_doctor_voodoo_restoration`
- `ACT_DOTA_CAST_ABILITY_5` — `bane_nightmare_end`

### Channelled (3)

- `ACT_DOTA_CAST_ABILITY_3` — `monkey_king_primal_spring`, `puck_phase_shift`
- `ACT_DOTA_CHANNEL_ABILITY_4` — `tinker_rearm`

### Other (33)

- `ACT_DOTA_CAST_ABILITY_1` — `pudge_meat_hook`, `sandking_burrowstrike`, `spirit_breaker_charge_of_darkness`, `tiny_avalanche`
- `ACT_DOTA_CAST_ABILITY_2` — `earth_spirit_rolling_boulder`, `gyrocopter_homing_missile`, `phantom_lancer_doppelwalk`, `rattletrap_power_cogs`, `razor_static_link`, `sandking_sand_storm`, `slark_pounce`, `tiny_toss`, `tusk_snowball`
- `ACT_DOTA_CAST_ABILITY_3` — `mirana_leap`, `phoenix_sun_ray`, `sniper_take_aim`
- `ACT_DOTA_CAST_ABILITY_4` — `huskar_life_break`, `lone_druid_true_form_battle_cry`, `lycan_shapeshift`, `medusa_stone_gaze`, `mirana_invis`, `mirana_solar_flare`, `rattletrap_hookshot`, `rattletrap_jetpack`, `skeleton_king_reincarnation`, `windrunner_focusfire`
- `ACT_DOTA_CAST_ABILITY_5` — `bounty_hunter_lookout`, `nyx_assassin_unburrow`, `tinker_warp_grenade`
- `ACT_DOTA_OVERRIDE_ABILITY_3` — `jakiro_ice_path_detonate`, `snapfire_lil_shredder`
- `ACT_DOTA_OVERRIDE_ABILITY_4` — `meepo_petrify`
- `ACT_DOTA_VIPER_DIVE` — `juggernaut_vaulted_strike`
