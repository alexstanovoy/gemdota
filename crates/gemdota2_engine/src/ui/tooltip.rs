//! Hover-driven stock Panorama tooltips built strictly from displayed HUD
//! state, `dotaoss_core` metadata, and mounted stock localization tables.
use crate::api::{TickRate, WorldFrame};
use alloc::{
    boxed::Box, collections::BTreeMap, format, string::String, string::ToString, sync::Arc,
    vec::Vec,
};
use dotaoss_core::{
    AbilityData, AbilityValue, Behavior, Bonus, Dec, Dispel, EffectSource, EffectStat,
    HERO_LEVELUP, Laying, Pierces, SCEPTER_BONUS, SHARD_BONUS, TargetTeam, UnitTargets,
    ability_data, effect_source, effect_stat, hero_data, rules, upgrade_option,
};
use dotaoss_proto::{
    AbilityId, Aim, Attribute, DamageKind, EffectView, Fixed, HeroId, Inflictor, ItemId,
    NeutralEquipmentView, PlayerView, Talents, UnitView,
};
use gemdota2_assets::{Aghanim, HeroScriptMeta};
use gemdota2_ui::{Image, LocKey, PanelId, PlayerText, SpecialValue, Target, Ui, hud};

/// Live hero progression state driving dynamic talent, Scepter, Shard, and hero-level
/// tooltip value resolution directly from `dotaoss_core`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeroBonusContext {
    pub hero: Option<HeroId>,
    pub hero_level: u8,
    pub learned_talents: Talents,
    pub has_scepter: bool,
    pub has_shard: bool,
    pub scepter_option: Option<u8>,
    pub shard_option: Option<u8>,
}

impl HeroBonusContext {
    pub(super) fn from_views(
        frame: &WorldFrame<'_>,
        player: Option<&PlayerView>,
        unit: Option<&UnitView>,
    ) -> Self {
        let owner_player = unit
            .and_then(|u| u.owner)
            .and_then(|slot| frame.players().iter().find(|p| p.slot == slot))
            .or(player);
        let hero = unit
            .and_then(|u| u.hero)
            .or_else(|| owner_player.map(|p| p.hero));
        let hero_level = unit
            .map(|u| u.level)
            .or_else(|| owner_player.map(|p| p.level))
            .unwrap_or(0);
        let learned_talents = owner_player
            .and_then(|p| frame.shop_view().talents.iter().find(|t| t.slot == p.slot))
            .map_or(Talents::default(), |t| t.learned);
        let has_scepter = owner_player.is_some_and(|p| {
            p.scepter_active.unwrap_or(false) || p.upgrades.is_some_and(|u| u.scepter_blessing)
        });
        let has_shard = owner_player.is_some_and(|p| p.upgrades.is_some_and(|u| u.shard));
        let scepter_option = owner_player
            .and_then(|p| p.upgrades)
            .and_then(|u| (u.scepter_option > 0).then_some(u.scepter_option));
        let shard_option = owner_player
            .and_then(|p| p.upgrades)
            .and_then(|u| (u.shard_option > 0).then_some(u.shard_option));
        Self {
            hero,
            hero_level,
            learned_talents,
            has_scepter,
            has_shard,
            scepter_option,
            shard_option,
        }
    }

    /// A hero that has learned nothing and holds nothing.
    pub(super) fn of_hero(hero: HeroId) -> Self {
        Self {
            hero: Some(hero),
            hero_level: 1,
            ..Self::default()
        }
    }

    /// What `unit` and its player have learned and hold.
    pub(crate) fn of_unit(frame: &WorldFrame<'_>, unit: &UnitView) -> Self {
        Self::from_views(frame, None, Some(unit))
    }

    /// A value of an ability of a unit with these bonuses, at a level counted from zero.
    pub(crate) fn value(&self, value: &AbilityValue, level: usize) -> Dec {
        eval_ability_value_at(value, level, self)
    }

    fn holds_bonus(&self, key: &str) -> bool {
        if key == HERO_LEVELUP {
            return false;
        }
        if let Some(opt) = upgrade_option(key, SCEPTER_BONUS) {
            return self.has_scepter
                && (opt == 0 || self.scepter_option.is_none_or(|chosen| chosen == opt));
        }
        if let Some(opt) = upgrade_option(key, SHARD_BONUS) {
            return self.has_shard
                && (opt == 0 || self.shard_option.is_none_or(|chosen| chosen == opt));
        }
        self.hero
            .is_some_and(|h| dotaoss_core::has_talent_key_of(h, self.learned_talents, key))
    }
}

pub(super) struct TooltipArt<'a> {
    pub ability_icons: &'a BTreeMap<AbilityId, Image>,
    pub item_icons: &'a BTreeMap<ItemId, Image>,
    pub hero_faces: &'a BTreeMap<HeroId, Image>,
    pub ability_hosts: &'a [PanelId],
    pub ability_buttons: &'a [PanelId],
    pub abilities: &'a [hud::AbilitySlot],
    pub item_hosts: &'a [PanelId],
    pub item_buttons: &'a [PanelId],
    pub shop: &'a super::shop::Shop,
    pub scripts: &'a BTreeMap<HeroId, HeroScriptMeta>,
    pub keys: Option<&'a crate::keys::Keys>,
    pub flipped: bool,
    pub alt_held: bool,
}

impl TooltipArt<'_> {
    fn upgrades<'a>(&'a self, ui: &'a Ui, rate: TickRate) -> super::aghs::Upgrades<'a> {
        super::aghs::Upgrades {
            ui,
            scripts: self.scripts,
            icons: self.ability_icons,
            rate,
        }
    }

    /// The key of an order, as it is written on the keyboard.
    fn hotkey(&self, action: &str) -> Option<PlayerText> {
        let chord = self.keys?.chord_for_action(action)?;
        PlayerText::new(&chord.display()).ok()
    }
}

/// Build a stock `DOTATooltipAbility` directly from `dotaoss_core` for an out-of-match
/// hero showcase screen (`DOTAHeroPageNewV2`), anchored to `anchor`.
pub fn hero_ability_tooltip(
    ui: &Ui,
    hero: HeroId,
    ability: AbilityId,
    anchor: PanelId,
    ability_icons: &BTreeMap<AbilityId, Image>,
) -> Option<hud::Tooltip> {
    let def = dotaoss_core::ability_def(ability)?;
    let query = AbilityQuery {
        id: ability,
        level: None,
        current_mana: None,
        aim: def.aim,
        passive: def.passive,
    };
    let bonus_ctx = HeroBonusContext::of_hero(hero);
    let details = ability_details(ui, query, TickRate::DOTA, ability_icons, &bonus_ctx)?;
    let action = ui.panel(anchor).ok().and_then(|p| p.action);
    Some(hud::Tooltip {
        target: Target {
            panel: anchor,
            action,
        },
        side: edge(ui, anchor, anchor, hud::Edge::Below),
        body: hud::TooltipBody::Ability(details),
    })
}

pub(super) fn resolve(
    hud: &hud::Hud,
    frame: &WorldFrame<'_>,
    player: Option<&PlayerView>,
    unit: Option<&UnitView>,
    art: &TooltipArt<'_>,
) -> Option<hud::Tooltip> {
    let ui = &hud.ui;
    let mut cursor = ui.hovered()?;
    let rate = frame.rate();
    loop {
        if let Some(index) = art.ability_hosts.iter().position(|&id| id == cursor) {
            let unit = unit?;
            let (slot, ability) = super::bar::buttons(unit.hero, &unit.abilities).nth(index)?;
            let anchor = *art.ability_buttons.get(index)?;
            if super::bar::is_empty(ability) {
                let key = super::bar::placeholder(unit.hero, slot)?;
                return Some(hud::Tooltip {
                    target: target(ui, anchor)?,
                    side: edge(ui, cursor, anchor, hud::Edge::Right),
                    body: hud::TooltipBody::Ability(placeholder_details(ui, key)?),
                });
            }
            let query = AbilityQuery {
                id: ability.id,
                level: ability.level.map(u16::from),
                current_mana: ability.mana_cost,
                aim: ability.aim,
                passive: ability.passive,
            };
            let bonus_ctx = HeroBonusContext::from_views(frame, player, Some(unit));
            let mut details = ability_details(ui, query, rate, art.ability_icons, &bonus_ctx)?;
            details.shows_notes = art.alt_held;
            // Use the freshly computed action bound in this same frame so hovering across an
            // action revision update never triggers a 1-frame stale-rebind close/reappear flicker.
            let action = art.abilities.get(index).and_then(|s| s.action);
            return Some(hud::Tooltip {
                target: Target {
                    panel: anchor,
                    action,
                },
                side: edge(ui, cursor, anchor, hud::Edge::Right),
                body: hud::TooltipBody::Ability(details),
            });
        }
        if let Some(index) = art.item_hosts.iter().position(|&id| id == cursor) {
            let anchor = *art.item_buttons.get(index)?;
            let actor = unit?;
            if index > 9 {
                let held = actor.neutral.as_ref()?;
                return Some(hud::Tooltip {
                    target: target(ui, anchor)?,
                    side: edge(ui, cursor, anchor, hud::Edge::Right),
                    body: hud::TooltipBody::Neutral(Box::new(neutral_item(ui, held, rate, art)?)),
                });
            }
            let (item_id, level, mana_cost, aim) = if index < 9 {
                let item = actor.items.get(index)?.as_ref()?;
                (
                    item.id,
                    Some(u16::from(item.level)),
                    Some(item.mana_cost),
                    item.aim,
                )
            } else {
                let item = actor.town_portal.as_ref()?;
                (
                    item.id,
                    Some(u16::from(item.level)),
                    Some(item.mana_cost),
                    item.aim,
                )
            };
            let details = item_details(
                ui,
                ItemQuery {
                    id: item_id,
                    level,
                    current_mana: mana_cost,
                    aim,
                    player_gold: None,
                    from_shop: false,
                },
                rate,
                art,
            )?;
            return Some(hud::Tooltip {
                target: target(ui, anchor)?,
                side: edge(ui, cursor, anchor, hud::Edge::Right),
                body: hud::TooltipBody::Item(details),
            });
        }
        if let Some(shop_item) = hud.shop_item_at_panel(cursor) {
            let raw_id = ItemId(u16::try_from(shop_item.get().checked_sub(1)?).ok()?);
            let fallback = if art.flipped {
                hud::Edge::Right
            } else {
                hud::Edge::Left
            };
            let product = hud.shop_product_at_panel(cursor);
            if let Some(shelf) = product.and_then(|product| product.neutral) {
                let told = neutral_product(ui, shelf, raw_id, rate, art)?;
                return Some(hud::Tooltip {
                    target: target(ui, cursor)?,
                    side: edge(ui, cursor, cursor, fallback),
                    body: hud::TooltipBody::Neutral(Box::new(told)),
                });
            }
            let player_gold = player.and_then(|p| p.gold).filter(|_| !art.shop.gives());
            let mut details = item_details(
                ui,
                ItemQuery {
                    id: raw_id,
                    level: Some(1),
                    current_mana: None,
                    aim: None,
                    player_gold,
                    from_shop: true,
                },
                rate,
                art,
            )?;
            if let Some(aghanim) = aghanim_of(raw_id)
                && let Some(buyer) = player
            {
                details.upgrades = art.upgrades(ui, rate).for_buyer(buyer.hero, aghanim);
            }
            if let Some(cost) = art.shop.offer_cost(raw_id) {
                details.cost = Some(cost as i32);
                details.gold_deficit =
                    player_gold.and_then(|g| (cost as i32 > g).then_some(cost as i32 - g));
            }
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, fallback),
                body: hud::TooltipBody::Item(details),
            });
        }
        if let Some(hero) = hud.hero_demo_pick_at_panel(cursor) {
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, hud::Edge::Right),
                body: hud::TooltipBody::Hero {
                    name: hero.name.clone(),
                    portrait: hero.portrait.clone(),
                },
            });
        }
        if let Some(index) = hud.buff_panels().iter().position(|&id| id == cursor) {
            return buff_tooltip(
                ui,
                BuffQuery {
                    frame,
                    panel: cursor,
                    unit: unit?,
                    harmful: false,
                    index,
                },
                rate,
            );
        }
        if let Some(index) = hud.debuff_panels().iter().position(|&id| id == cursor) {
            return buff_tooltip(
                ui,
                BuffQuery {
                    frame,
                    panel: cursor,
                    unit: unit?,
                    harmful: true,
                    index,
                },
                rate,
            );
        }
        if cursor == hud.gold_panel() {
            let p = player?;
            let total = p.gold.unwrap_or(0);
            let reliable = p.reliable_gold.unwrap_or(0).clamp(0, total.max(0));
            let unreliable = total.saturating_sub(reliable);
            let buyback_cost = p.buyback.map_or(0, |b| b.cost);
            let death_cost = dotaoss_core::player_death_cost(p).unwrap_or(0);
            let death_seconds = p.death_time.map_or(0, |t| ticks_to_secs(t.count(), rate));
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, hud::Edge::Above),
                body: hud::TooltipBody::Gold {
                    reliable,
                    unreliable,
                    buyback_cost,
                    death_cost,
                    death_seconds,
                },
            });
        }
        if cursor == hud.glyph_panel() {
            let glyph = frame
                .glyph()
                .or_else(|| player.and_then(|p| frame.glyph_for(p.team)))?;
            let fallback = if art.flipped {
                hud::Edge::Left
            } else {
                hud::Edge::Right
            };
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, fallback),
                body: hud::TooltipBody::Glyph {
                    charges: glyph.charges.map_or(0, u16::from),
                    cooldown_seconds: glyph
                        .ready_after
                        .map_or(0, |t| ticks_to_secs(t.count(), rate)),
                    use_cooldown_seconds: span_to_secs(rules::GLYPH_USE_COOLDOWN),
                    base_cooldown_seconds: span_to_secs(rules::GLYPH_RECHARGE),
                    hotkey: art.hotkey("ActivateGlyph"),
                },
            });
        }
        if cursor == hud.scan_panel() {
            let scan = frame.scan()?;
            let mut sides = frame.shop_view().scans.iter();
            let side = sides.find(|side| Some(side.team) == frame.perspective().viewer());
            let next_charge = side.and_then(|side| side.next_charge_in);
            let fallback = if art.flipped {
                hud::Edge::Left
            } else {
                hud::Edge::Right
            };
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, fallback),
                body: hud::TooltipBody::Scan {
                    charges: u16::from(scan.charges),
                    cooldown_seconds: next_charge
                        .filter(|_| scan.charges == 0)
                        .map_or(0, |t| ticks_to_secs(t.count(), rate)),
                    base_cooldown_seconds: span_to_secs(rules::SCAN_RECHARGE),
                    hotkey: art.hotkey("ActivateRadar"),
                },
            });
        }
        if hud.innate_icon() == Some(cursor) {
            let hero = inspected_hero(player, unit)?;
            let innate_id = super::bar::innate_of(hero)?;
            let def = dotaoss_core::ability_def(innate_id)?;
            let query = AbilityQuery {
                id: innate_id,
                level: Some(1),
                current_mana: None,
                aim: def.aim,
                passive: def.passive,
            };
            let bonus_ctx = HeroBonusContext::from_views(frame, player, unit);
            let mut ability = ability_details(ui, query, rate, art.ability_icons, &bonus_ctx)?;
            ability.shows_notes = art.alt_held;
            let is_linked = !super::bar::told_by_badge(innate_id);
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, hud::Edge::Above),
                body: hud::TooltipBody::Innate(Box::new(hud::Innate { ability, is_linked })),
            });
        }
        if hud.aghs_panels().contains(&cursor) {
            let hero = inspected_hero(player, unit)?;
            let owner = HeroBonusContext::from_views(frame, player, unit);
            let status = art.upgrades(ui, rate).status(hero, unit, &owner);
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, hud::Edge::Above),
                body: hud::TooltipBody::Aghanim(Box::new(status)),
            });
        }
        let courier_select = hud.courier_select_panel();
        let over_courier_select = cursor == courier_select
            || (cursor == hud.courier_panel()
                && ui.pointer_pos().is_some_and(|pt| {
                    ui.panel(courier_select)
                        .is_ok_and(|p| p.geometry.visible && p.geometry.bounds().contains(pt))
                }));
        if over_courier_select
            && let Some(tok) = opt_token(ui, "dota_settings_selectcourier")
                .or_else(|| opt_token(ui, "DOTA_HUD_SelectCourier"))
        {
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, courier_select, hud::Edge::Above),
                body: hud::TooltipBody::Text {
                    title: None,
                    text: tok,
                    style_class: None,
                },
            });
        }
        if let Some(index) = hud.top_player_panels().iter().position(|&id| id == cursor)
            && let Some(tip) = topbar_tooltip(ui, frame, cursor, index, rate, art)
        {
            return Some(tip);
        }
        if let Some(handler) = ui.panel(cursor).ok().and_then(|p| p.attr("onmouseover"))
            && let Some(tip) = resolve_xml_handler(ui, cursor, handler, frame, unit, art)
        {
            return Some(tip);
        }
        cursor = ui.panel(cursor).ok()?.parent?;
    }
}

/// Data-driven tooltip dispatch from stock XML `onmouseover` handlers.
fn resolve_xml_handler(
    ui: &Ui,
    panel: PanelId,
    handler: &str,
    frame: &WorldFrame<'_>,
    unit: Option<&UnitView>,
    art: &TooltipArt<'_>,
) -> Option<hud::Tooltip> {
    let rate = frame.rate();
    let trimmed = handler.trim();
    if trimmed.contains("DOTAHUDShowDamageArmorTooltip") {
        let info = unit_damage_armor(unit?, rate);
        return Some(hud::Tooltip {
            target: target(ui, panel)?,
            side: edge(ui, panel, panel, hud::Edge::Above),
            body: hud::TooltipBody::UnitDamageArmor(Box::new(info)),
        });
    }
    if trimmed.contains("DOTAHUDMouseOverNeutralCrafting") {
        let tiers = super::neutrals::tier_times(super::neutrals::game_seconds(frame));
        return Some(hud::Tooltip {
            target: target(ui, panel)?,
            side: edge(ui, panel, panel, hud::Edge::Right),
            body: hud::TooltipBody::NeutralCrafting(tiers),
        });
    }
    let bosses = super::controls::compute_boss_timers(frame);
    let boss = if trimmed.contains("DOTAHUDShowRoshanTimerTooltip") {
        let roshan = bosses.roshan?;
        let holder = roshan.aegis_holder.and_then(|key| {
            let face = dotaoss_core::hero_by_key(key).and_then(|hero| art.hero_faces.get(&hero));
            Some((opt_token(ui, key)?, face.cloned()))
        });
        Some(hud::Boss::Roshan {
            status: roshan.status,
            pit: roshan.pit,
            holder,
            seconds: roshan.seconds,
        })
    } else if trimmed.contains("DOTAHUDShowTormentorTimerTooltip") {
        let tormentor = bosses.tormentor?;
        Some(hud::Boss::Tormentor {
            status: tormentor.status,
            side: tormentor.side,
            seconds: tormentor.seconds,
        })
    } else {
        None
    };
    if let Some(boss) = boss {
        return Some(hud::Tooltip {
            target: target(ui, panel)?,
            side: edge(ui, panel, panel, hud::Edge::Right),
            body: hud::TooltipBody::Boss(boss),
        });
    }
    if let Some((title_raw, text_raw, style_class)) = parse_text_tooltip_call(trimmed) {
        let text = opt_token(ui, text_raw)?;
        let title = match title_raw {
            Some(tok) => Some(opt_token(ui, tok)?),
            None => None,
        };
        return Some(hud::Tooltip {
            target: target(ui, panel)?,
            side: edge(ui, panel, panel, hud::Edge::Above),
            body: hud::TooltipBody::Text {
                title,
                text,
                style_class: style_class.map(ToString::to_string),
            },
        });
    }
    None
}

fn parse_text_tooltip_call(handler: &str) -> Option<(Option<&str>, &str, Option<&str>)> {
    let parse_args = |prefix: &str| -> Option<Vec<&str>> {
        let rest = handler.strip_prefix(prefix)?.trim_start();
        let inner = rest.strip_prefix('(')?.split(')').next()?;
        Some(
            inner
                .split(',')
                .map(|a| a.trim().trim_matches(['\'', '"']))
                .filter(|a| !a.is_empty())
                .collect(),
        )
    };
    if let Some(args) = parse_args("UIShowTitleTextTooltip")
        && args.len() >= 2
    {
        return Some((Some(args[0]), args[1], None));
    }
    if let Some(args) = parse_args("UIShowTextTooltipStyled")
        && args.len() >= 2
    {
        return Some((None, args[0], Some(args[1])));
    }
    if let Some(args) = parse_args("UIShowTextTooltip")
        && !args.is_empty()
    {
        return Some((None, args[0], None));
    }
    None
}

fn unit_damage_armor(unit: &UnitView, rate: TickRate) -> hud::UnitDamageArmor {
    let fixed_to_tenths = |f: Fixed| -> i32 {
        let tenths = i64::from(f.raw) * 10;
        let rounded = (tenths.abs() + 32768) >> 16;
        (rounded * tenths.signum()) as i32
    };
    let round_div = |num: i64, den: i64| -> i32 {
        let rounded = (num.abs() + den / 2) / den;
        (rounded * num.signum()) as i32
    };
    let physical_resist_pct =
        (10000 - dotaoss_core::mitigate(10000, DamageKind::Physical, unit.armor, 0)) / 100;
    let magic_resist_pct = dotaoss_core::magic_resist_bp(unit.magic_resist) / 100;
    let status_resist_pct = ((i64::from(unit.status_resist.raw) * 100 + 32768) >> 16) as i32;
    let evasion_pct = ((i64::from(unit.evasion.raw) * 100 + 32768) >> 16) as i32;
    let seconds_per_attack_hundredths =
        ((u64::from(unit.attack_time.millis()) + 5) / 10).min(u64::from(i32::MAX as u32)) as i32;

    let is_hero = unit.hero.is_some();
    let primary = unit
        .primary
        .map(|attr| match attr {
            Attribute::Strength => hud::PrimaryAttribute::Strength,
            Attribute::Agility => hud::PrimaryAttribute::Agility,
            Attribute::Intelligence => hud::PrimaryAttribute::Intelligence,
        })
        .or_else(|| is_hero.then_some(hud::PrimaryAttribute::Universal));
    let hero_data = unit.hero.and_then(dotaoss_core::hero_data);
    let str_gain_t = hero_data.map_or(0, |d| round_div(i64::from(d.strength_gain.0), 100));
    let agi_gain_t = hero_data.map_or(0, |d| round_div(i64::from(d.agility_gain.0), 100));
    let int_gain_t = hero_data.map_or(0, |d| round_div(i64::from(d.intelligence_gain.0), 100));
    let all_gain_t = hero_data.map_or(0, |d| {
        let sum_milli = i64::from(d.strength_gain.0)
            + i64::from(d.agility_gain.0)
            + i64::from(d.intelligence_gain.0);
        round_div(
            sum_milli * i64::from(rules::UNIVERSAL_DAMAGE_NUM),
            100 * i64::from(rules::UNIVERSAL_DAMAGE_DEN),
        )
    });

    let attrs = unit.attributes;
    let attr_regen = dotaoss_core::attribute_regen_at(attrs, rate);
    let per_sec = i64::from(rate.per_second());
    let str_hp_regen_t = fixed_to_tenths(Fixed {
        raw: (i64::from(attr_regen.hp.raw) * per_sec)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    });
    let int_mana_regen_t = fixed_to_tenths(Fixed {
        raw: (i64::from(attr_regen.mana.raw) * per_sec)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    });
    let int_mr_tenths = round_div(
        i64::from(dotaoss_core::intelligence_magic_resist_bp(attrs)),
        10,
    );

    hud::UnitDamageArmor {
        is_hero,
        primary,
        attack_speed: unit.attack_speed,
        seconds_per_attack_hundredths,
        base_damage_min: unit.attack_damage_min,
        base_damage_max: unit.attack_damage_max,
        bonus_damage: None,
        base_attack_range: unit.attack_range.to_int(),
        bonus_attack_range: None,
        base_move_speed: unit.move_speed.to_int(),
        bonus_move_speed: None,
        base_spell_amp_tenths: 0,
        base_mana_regen_tenths: fixed_to_tenths(unit.mana_regen),
        bonus_mana_regen_tenths: None,
        base_armor_tenths: fixed_to_tenths(unit.armor),
        bonus_armor_tenths: None,
        physical_resist_pct,
        magic_resist_pct,
        status_resist_pct,
        slow_resist_pct: 0,
        evasion_pct,
        base_health_regen_tenths: fixed_to_tenths(unit.hp_regen),
        bonus_health_regen_tenths: None,
        base_strength: attrs.strength.to_int(),
        bonus_strength: None,
        strength_per_level_tenths: str_gain_t,
        base_agility: attrs.agility.to_int(),
        bonus_agility: None,
        agility_per_level_tenths: agi_gain_t,
        base_intelligence: attrs.intelligence.to_int(),
        bonus_intelligence: None,
        intelligence_per_level_tenths: int_gain_t,
        all_per_level_tenths: all_gain_t,
        primary_attribute_damage: dotaoss_core::primary_damage(attrs, unit.primary),
        strength_hp: dotaoss_core::strength_health(attrs.strength),
        strength_hp_regen_tenths: str_hp_regen_t,
        agility_armor_tenths: fixed_to_tenths(dotaoss_core::agility_armor(attrs)),
        agility_attack_speed: dotaoss_core::agility_attack_speed(attrs).to_int(),
        intelligence_mana: dotaoss_core::intelligence_mana(attrs.intelligence),
        intelligence_mana_regen_tenths: int_mana_regen_t,
        intelligence_magic_resist_tenths: int_mr_tenths,
    }
}

fn target(ui: &Ui, panel: PanelId) -> Option<Target> {
    Some(Target {
        panel,
        action: ui.panel(panel).ok()?.action,
    })
}

fn edge(ui: &Ui, host: PanelId, anchor: PanelId, fallback: hud::Edge) -> hud::Edge {
    ui.panel(anchor)
        .ok()
        .and_then(|p| p.style.tooltip_position)
        .or_else(|| ui.panel(host).ok().and_then(|p| p.style.tooltip_position))
        .unwrap_or(fallback)
}

fn ticks_to_secs(ticks: u32, rate: TickRate) -> u16 {
    ticks
        .div_ceil(u32::from(rate.per_second()))
        .min(u32::from(u16::MAX)) as u16
}

fn ticks_to_tenths(ticks: u32, rate: TickRate) -> u32 {
    let hz = u64::from(rate.per_second());
    ((u64::from(ticks) * 10 + hz / 2) / hz)
        .max(1)
        .min(u64::from(u32::MAX)) as u32
}

fn ms_to_tenths(ms: u32) -> u32 {
    (ms.saturating_add(50) / 100).max(1)
}

fn format_tenths(tenths: u32) -> String {
    let whole = tenths / 10;
    let frac = tenths % 10;
    if frac == 0 {
        format!("{whole}")
    } else {
        format!("{whole}.{frac}")
    }
}

pub(super) fn opt_token(ui: &Ui, key: &str) -> Option<LocKey> {
    ui.token(key).ok()
}

/// The hero that the middle of the HUD tells of.
fn inspected_hero(player: Option<&PlayerView>, unit: Option<&UnitView>) -> Option<HeroId> {
    match unit {
        Some(unit) => unit.hero,
        None => player.map(|player| player.hero),
    }
}

/// Which upgrade an item of the shop brings. What is made of the Scepter brings what it does.
fn aghanim_of(item: ItemId) -> Option<Aghanim> {
    let is_or_has = |upgrade: ItemId| {
        let parts = dotaoss_core::item_def(item).map_or(&[][..], |def| def.components);
        item == upgrade || parts.contains(&upgrade)
    };
    if is_or_has(dotaoss_core::SCEPTER_ITEM) {
        Some(Aghanim::Scepter)
    } else if is_or_has(dotaoss_core::SHARD_ITEM) {
        Some(Aghanim::Shard)
    } else {
        None
    }
}

/// What is told of an ability that does nothing but keep a slot.
fn placeholder_details(ui: &Ui, key: &str) -> Option<hud::Details> {
    let prefix = format!("DOTA_Tooltip_ability_{key}");
    Some(hud::Details {
        name: Some(opt_token(ui, &prefix)?),
        level: Some(0),
        description: opt_token(ui, &format!("{prefix}_Description")),
        cast_type: opt_token(ui, "DOTA_ToolTip_Ability_Passive"),
        ..hud::Details::default()
    })
}

struct AbilityQuery {
    id: AbilityId,
    level: Option<u16>,
    current_mana: Option<i32>,
    aim: Aim,
    passive: bool,
}

fn span_to_secs(span: dotaoss_proto::GameSpan) -> u16 {
    (span.millis() / 1000).min(u32::from(u16::MAX)) as u16
}

fn collapse_or_collect_levels(mut values: Vec<Arc<str>>) -> Vec<Arc<str>> {
    if values.len() > 1 && values.iter().all(|v| v == &values[0]) {
        values.truncate(1);
    }
    values
}

fn format_dec_levels(levels: &[Dec]) -> Vec<Arc<str>> {
    collapse_or_collect_levels(
        levels
            .iter()
            .map(|&d| Arc::<str>::from(format_dec(d)))
            .collect(),
    )
}

fn eval_ability_value_at(val: &AbilityValue, level: usize, ctx: &HeroBonusContext) -> Dec {
    let mut out = val.talented(level, |k| ctx.holds_bonus(k));
    if ctx.hero_level > 0 {
        let pct: i64 = val
            .bonuses
            .iter()
            .filter_map(|&(k, bonus)| match bonus {
                Bonus::Percent(p) if ctx.holds_bonus(k) => Some(i64::from(p.0)),
                _ => None,
            })
            .sum();
        for &(_, bonus) in val.bonuses {
            if let Bonus::HeroLevels { add, every } = bonus
                && every > 0
            {
                let steps = i64::from(ctx.hero_level / every);
                let added = i64::from(add.0) * steps * (100_000 + pct) / 100_000;
                out = Dec(out
                    .0
                    .saturating_add(added.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32));
            }
        }
    }
    out
}

fn eval_ability_value_decs(val: &AbilityValue, ctx: &HeroBonusContext) -> Vec<Dec> {
    let mut count = val.levels.len();
    for &(k, bonus) in val.bonuses {
        if ctx.holds_bonus(k) {
            match bonus {
                Bonus::Add(lvls) | Bonus::Set(lvls) | Bonus::PercentLevels(lvls) => {
                    count = count.max(lvls.len());
                }
                _ => {}
            }
        }
    }
    (0..count)
        .map(|lvl| eval_ability_value_at(val, lvl, ctx))
        .collect()
}

fn bonus_delta_levels(bonus: Bonus) -> Vec<Arc<str>> {
    let abs_fmt = |d: Dec| Arc::<str>::from(format_dec(Dec(d.0.saturating_abs())));
    match bonus {
        Bonus::Add(lvls) | Bonus::Set(lvls) | Bonus::PercentLevels(lvls) => {
            collapse_or_collect_levels(lvls.iter().copied().map(abs_fmt).collect())
        }
        Bonus::Times(factor) => alloc::vec![abs_fmt(factor)],
        Bonus::Percent(pct) => alloc::vec![abs_fmt(pct)],
        Bonus::HeroLevels { add, .. } => alloc::vec![abs_fmt(add)],
    }
}

fn push_unique_special(out: &mut Vec<SpecialValue>, name: &str, levels: Vec<Arc<str>>) {
    if levels.is_empty() {
        return;
    }
    let lower = name.to_ascii_lowercase();
    if !out.iter().any(|s| s.name.as_ref() == lower) {
        out.push(SpecialValue {
            name: Arc::from(lower),
            levels,
        });
    }
}

fn push_ability_data_specials(
    data: &AbilityData,
    ctx: &HeroBonusContext,
    out: &mut Vec<SpecialValue>,
) {
    for val in data.values {
        let decs = eval_ability_value_decs(val, ctx);
        let levels = format_dec_levels(&decs);
        push_unique_special(out, val.name, levels);
    }
    if data.cast_range.iter().any(|&v| v > 0) {
        let levels = collapse_or_collect_levels(
            data.cast_range
                .iter()
                .map(|v| Arc::<str>::from(v.to_string()))
                .collect(),
        );
        push_unique_special(out, "abilitycastrange", levels);
    }
    if data.channel.iter().any(|ms| ms.0 > 0) {
        let levels = collapse_or_collect_levels(
            data.channel
                .iter()
                .map(|ms| Arc::<str>::from(format_dec(Dec(ms.0.min(i32::MAX as u32) as i32))))
                .collect(),
        );
        push_unique_special(out, "abilitychanneltime", levels);
    }
    if data.cooldown.iter().any(|ms| ms.0 > 0) {
        let levels = collapse_or_collect_levels(
            data.cooldown
                .iter()
                .map(|ms| Arc::<str>::from(format_dec(Dec(ms.0.min(i32::MAX as u32) as i32))))
                .collect(),
        );
        push_unique_special(out, "abilitycooldown", levels);
    }
    if data.mana.iter().any(|&v| v > 0) {
        let levels = collapse_or_collect_levels(
            data.mana
                .iter()
                .map(|v| Arc::<str>::from(v.to_string()))
                .collect(),
        );
        push_unique_special(out, "abilitymanacost", levels);
    }
    if data.cast_point.iter().any(|ms| ms.0 > 0) {
        let levels = collapse_or_collect_levels(
            data.cast_point
                .iter()
                .map(|ms| Arc::<str>::from(format_dec(Dec(ms.0.min(i32::MAX as u32) as i32))))
                .collect(),
        );
        push_unique_special(out, "abilitycastpoint", levels);
    }
}

/// Build live `%var%` tooltip special values for an ability directly from `dotaoss_core`,
/// applying active talents, Aghanim's Scepter, Aghanim's Shard, and hero-level scaling.
pub fn ability_specials_from_core(
    key: &str,
    ctx: &HeroBonusContext,
    mana: &[u16],
    cooldown_tenths: &[u32],
) -> Vec<SpecialValue> {
    let mut out = Vec::new();
    if let Some(data) = ability_data(key) {
        push_ability_data_specials(data, ctx, &mut out);
    }
    if !mana.is_empty() {
        push_unique_special(
            &mut out,
            "abilitymanacost",
            collapse_or_collect_levels(mana.iter().map(|v| Arc::from(v.to_string())).collect()),
        );
    }
    if !cooldown_tenths.is_empty() {
        push_unique_special(
            &mut out,
            "abilitycooldown",
            collapse_or_collect_levels(
                cooldown_tenths
                    .iter()
                    .map(|&v| Arc::from(format_tenths(v)))
                    .collect(),
            ),
        );
    }
    out
}

/// Build `%var%` and `%bonus_<var>%` tooltip special values for an ability's Aghanim's Scepter
/// (`is_scepter = true`) or Aghanim's Shard (`is_scepter = false`) upgrade section directly
/// from `dotaoss_core`.
pub fn upgrade_specials_from_core(
    key: &str,
    base_ctx: &HeroBonusContext,
    is_scepter: bool,
) -> Vec<SpecialValue> {
    let mut upgraded = *base_ctx;
    if is_scepter {
        upgraded.has_scepter = true;
    } else {
        upgraded.has_shard = true;
    }
    let mut out = ability_specials_from_core(key, &upgraded, &[], &[]);
    if let Some(data) = ability_data(key) {
        let upgrade_prefix = if is_scepter {
            SCEPTER_BONUS
        } else {
            SHARD_BONUS
        };
        for val in data.values {
            for &(bkey, bonus) in val.bonuses {
                if upgrade_option(bkey, upgrade_prefix).is_some() {
                    let delta = bonus_delta_levels(bonus);
                    push_unique_special(&mut out, &format!("bonus_{}", val.name), delta);
                }
            }
        }
    }
    out
}

/// Build `{s:bonus_<var>}` / `{s:value}` special values for a hero talent directly from
/// `dotaoss_core` (`SHARED_TALENT_ROWS` + all `AbilityValue::bonuses` of the hero's abilities).
pub fn talent_specials_from_core(hero: HeroId, talent_key: &str) -> Vec<SpecialValue> {
    let mut out = Vec::new();
    let plain = HeroBonusContext::default();
    if let Some(data) = ability_data(talent_key) {
        push_ability_data_specials(data, &plain, &mut out);
    }
    if let Some(hdata) = hero_data(hero) {
        for &ab_key in hdata.abilities.iter().chain(hdata.script_slots.iter()) {
            let Some(ab_data) = ability_data(ab_key) else {
                continue;
            };
            for val in ab_data.values {
                for &(bkey, bonus) in val.bonuses {
                    if bkey.eq_ignore_ascii_case(talent_key) {
                        let levels = bonus_delta_levels(bonus);
                        push_unique_special(
                            &mut out,
                            &format!("bonus_{}", val.name),
                            levels.clone(),
                        );
                        push_unique_special(&mut out, val.name, levels.clone());
                        push_unique_special(&mut out, "value", levels);
                    }
                }
            }
        }
    }
    out
}

/// Build `%var%` tooltip special values for an item directly from `dotaoss_core::item_def`.
pub fn item_specials_from_core(
    id: ItemId,
    rate: TickRate,
    mana: &[u16],
    cooldown_tenths: &[u32],
) -> Vec<SpecialValue> {
    let mut out = Vec::new();
    if let Some(def) = dotaoss_core::item_def(id) {
        for &(name, lvls) in def.values {
            push_unique_special(&mut out, name, format_dec_levels(lvls));
        }
        if def.cast_range > 0 {
            push_unique_special(
                &mut out,
                "abilitycastrange",
                alloc::vec![Arc::from(def.cast_range.to_string())],
            );
        }
        if def.channel_ms > 0 {
            let dec = Dec(def.channel_ms.min(i32::MAX as u32) as i32);
            push_unique_special(
                &mut out,
                "abilitychanneltime",
                alloc::vec![Arc::from(format_dec(dec))],
            );
        }
        if def.health_cost > 0 {
            push_unique_special(
                &mut out,
                "abilityhealthcost",
                alloc::vec![Arc::from(def.health_cost.to_string())],
            );
        }
        if def.duration > 0 {
            push_unique_special(
                &mut out,
                "abilityduration",
                alloc::vec![Arc::from(format_tenths(ticks_to_tenths(
                    def.duration,
                    rate
                )))],
            );
        }
        let charges = if def.max_charges > 0 {
            def.max_charges
        } else {
            def.charges
        };
        if charges > 0 {
            push_unique_special(
                &mut out,
                "abilitycharges",
                alloc::vec![Arc::from(charges.to_string())],
            );
        }
        if def.charge_restore_ticks > 0 {
            push_unique_special(
                &mut out,
                "abilitychargerestoretime",
                alloc::vec![Arc::from(format_tenths(ticks_to_tenths(
                    def.charge_restore_ticks,
                    rate,
                )))],
            );
        }
    }
    if !mana.is_empty() {
        push_unique_special(
            &mut out,
            "abilitymanacost",
            collapse_or_collect_levels(mana.iter().map(|v| Arc::from(v.to_string())).collect()),
        );
    }
    if !cooldown_tenths.is_empty() {
        push_unique_special(
            &mut out,
            "abilitycooldown",
            collapse_or_collect_levels(
                cooldown_tenths
                    .iter()
                    .map(|&v| Arc::from(format_tenths(v)))
                    .collect(),
            ),
        );
    }
    out
}

/// One tooltip localization token + `dotaoss_core`-derived specials entry used by exhaustive
/// zero-unresolved-token gates across all heroes, abilities, Scepter/Shard upgrades, talents,
/// and items.
#[cfg(any(test, feature = "snapshot"))]
#[derive(Clone, Debug)]
pub struct TooltipAuditEntry {
    pub category: &'static str,
    pub owner: &'static str,
    pub token_key: String,
    pub specials: Vec<SpecialValue>,
}

fn ability_has_upgrade(data: &AbilityData, is_scepter: bool) -> bool {
    if is_scepter && data.granted_by_scepter {
        return true;
    }
    if !is_scepter && data.granted_by_shard {
        return true;
    }
    let prefix = if is_scepter {
        SCEPTER_BONUS
    } else {
        SHARD_BONUS
    };
    data.values.iter().any(|val| {
        val.bonuses
            .iter()
            .any(|&(k, _)| upgrade_option(k, prefix).is_some())
    })
}

/// Enumerate every registered hero's abilities, active Scepter/Shard upgrade descriptions,
/// talents, and every non-retired item along with the live `dotaoss_core` specials used at runtime.
#[cfg(any(test, feature = "snapshot"))]
pub fn all_tooltip_audit_entries(rate: TickRate) -> Vec<TooltipAuditEntry> {
    let mut out = Vec::new();
    let plain = HeroBonusContext::default();
    let mut seen_abilities = alloc::collections::BTreeSet::new();
    for hdef in &dotaoss_core::HEROES {
        let Some(hdata) = hero_data(hdef.id) else {
            continue;
        };
        for &ab_key in hdata.abilities.iter().chain(hdata.script_slots.iter()) {
            if ab_key == "generic_hidden"
                || ab_key.starts_with("special_bonus_")
                || !seen_abilities.insert(ab_key)
            {
                continue;
            }
            out.push(TooltipAuditEntry {
                category: "ability",
                owner: ab_key,
                token_key: format!("DOTA_Tooltip_ability_{ab_key}_Description"),
                specials: ability_specials_from_core(ab_key, &plain, &[], &[]),
            });
            if let Some(ab_data) = ability_data(ab_key) {
                if ability_has_upgrade(ab_data, true) {
                    out.push(TooltipAuditEntry {
                        category: "scepter",
                        owner: ab_key,
                        token_key: format!("DOTA_Tooltip_ability_{ab_key}_scepter_description"),
                        specials: upgrade_specials_from_core(ab_key, &plain, true),
                    });
                }
                if ability_has_upgrade(ab_data, false) {
                    out.push(TooltipAuditEntry {
                        category: "shard",
                        owner: ab_key,
                        token_key: format!("DOTA_Tooltip_ability_{ab_key}_shard_description"),
                        specials: upgrade_specials_from_core(ab_key, &plain, false),
                    });
                }
            }
        }
        for &talent_key in &hdata.talents {
            out.push(TooltipAuditEntry {
                category: "talent",
                owner: talent_key,
                token_key: format!("DOTA_Tooltip_ability_{talent_key}"),
                specials: talent_specials_from_core(hdef.id, talent_key),
            });
        }
    }
    for idef in &dotaoss_core::ITEMS {
        if idef.retired || idef.key.is_empty() {
            continue;
        }
        let mut mana = Vec::new();
        if idef.mana_cost > 0 {
            mana.push(idef.mana_cost.min(i32::from(u16::MAX)) as u16);
        }
        let mut cd = Vec::new();
        if idef.cooldown > 0 {
            cd.push(ticks_to_tenths(idef.cooldown, rate));
        }
        out.push(TooltipAuditEntry {
            category: "item",
            owner: idef.key,
            token_key: format!("DOTA_Tooltip_ability_{}_Description", idef.key),
            specials: item_specials_from_core(idef.id, rate, &mana, &cd),
        });
    }
    out
}

/// The lines of an item or an ability that are told only on demand: that a root bars it, and those of
/// its own, which the texts number from zero.
fn notes(ui: &Ui, prefix: &str, root_disables: bool) -> Vec<LocKey> {
    /// More than anything has.
    const MAX_NOTES: usize = 32;
    let note = |index: usize| opt_token(ui, &format!("{prefix}_Note{index}"));
    let rooted = root_disables.then(|| opt_token(ui, "DOTA_ToolTip_Disabled_By_Root"));
    let own = (0..MAX_NOTES).map_while(note);
    rooted.flatten().into_iter().chain(own).collect()
}

fn ability_details(
    ui: &Ui,
    q: AbilityQuery,
    rate: TickRate,
    icons: &BTreeMap<AbilityId, Image>,
    bonus_ctx: &HeroBonusContext,
) -> Option<hud::Details> {
    let def = dotaoss_core::ability_def(q.id)?;
    let prefix = format!("DOTA_Tooltip_ability_{}", def.key);
    let name = opt_token(ui, &prefix)?;
    let description = opt_token(ui, &format!("{prefix}_Description"));
    let core_data = ability_data(def.key);
    let scepter_description = core_data
        .filter(|d| ability_has_upgrade(d, true))
        .and_then(|_| opt_token(ui, &format!("{prefix}_scepter_description")));
    let shard_description = core_data
        .filter(|d| ability_has_upgrade(d, false))
        .and_then(|_| opt_token(ui, &format!("{prefix}_shard_description")));
    let lore = opt_token(ui, &format!("{prefix}_Lore"));
    let aim = (!q.passive).then_some(q.aim);
    let immunity_key = match def.pierces {
        Pierces::Yes | Pierces::NotCouriers => Some("DOTA_ToolTip_PiercesSpellImmunity_Yes"),
        Pierces::No if !q.passive => Some("DOTA_ToolTip_PiercesSpellImmunity_No"),
        Pierces::No => None,
    };
    let dispel_key = match def.dispel {
        Dispel::Basic => Some("DOTA_ToolTip_Dispellable_Yes"),
        Dispel::Strong => Some("DOTA_ToolTip_Dispellable_StrongOnly"),
        Dispel::No => Some("DOTA_ToolTip_Dispellable_No"),
        Dispel::Unstated => None,
    };
    let (mut mana, cooldown_tenths) = ability_costs(def, bonus_ctx, rate);
    if mana.is_empty()
        && let Some(cost) = q.current_mana
        && cost > 0
    {
        mana.push(cost.min(i32::from(u16::MAX)) as u16);
    }
    let specials = ability_specials_from_core(def.key, bonus_ctx, &mana, &cooldown_tenths);
    let scepter_specials = if scepter_description.is_some() {
        upgrade_specials_from_core(def.key, bonus_ctx, true)
    } else {
        Vec::new()
    };
    let shard_specials = if shard_description.is_some() {
        upgrade_specials_from_core(def.key, bonus_ctx, false)
    } else {
        Vec::new()
    };
    Some(hud::Details {
        name: Some(name),
        level: q.level.filter(|&n| n > 0),
        icon: icons.get(&q.id).cloned(),
        description,
        has_scepter: bonus_ctx.has_scepter,
        scepter_description,
        scepter_specials,
        has_shard: bonus_ctx.has_shard,
        shard_description,
        shard_specials,
        lore,
        cast_type: opt_token(ui, cast_kind(def.behavior, aim)),
        target_type: None,
        immunity: immunity_key.and_then(|k| opt_token(ui, k)),
        dispel: dispel_key.and_then(|k| opt_token(ui, k)),
        breakable: def.breakable,
        cast_range: None,
        notes: notes(ui, &prefix, def.root_disables()),
        shows_notes: false,
        mana,
        cooldown_tenths,
        cost: None,
        available_main_shop: false,
        available_secret_shop: false,
        gold_deficit: None,
        specials,
        upgrades: Vec::new(),
    })
}

/// The mana that an ability costs at each level, and the tenths of a second it rests after a cast.
pub(super) fn ability_costs(
    def: &dotaoss_core::AbilityDef,
    bonus_ctx: &HeroBonusContext,
    rate: TickRate,
) -> (Vec<u16>, Vec<u32>) {
    let core_data = ability_data(def.key);
    let mut mana: Vec<u16> = if let Some(val) = core_data.and_then(|d| {
        d.values
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case("abilitymanacost"))
    }) {
        eval_ability_value_decs(val, bonus_ctx)
            .into_iter()
            .map(|d| d.int())
            .filter(|&v| v > 0)
            .map(|v| v.min(i32::from(u16::MAX)) as u16)
            .collect()
    } else {
        def.mana
            .iter()
            .copied()
            .filter(|&v| v > 0)
            .map(|v| v.min(i32::from(u16::MAX)) as u16)
            .collect()
    };
    if mana.len() > 1 && mana.iter().all(|&v| v == mana[0]) {
        mana.truncate(1);
    }
    let mut cooldown_tenths: Vec<u32> = if let Some(val) = core_data.and_then(|d| {
        d.values
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case("abilitycooldown"))
    }) {
        eval_ability_value_decs(val, bonus_ctx)
            .into_iter()
            .filter(|d| d.0 > 0)
            .map(|d| ms_to_tenths(d.0 as u32))
            .collect()
    } else if !def.cooldown_ms.is_empty() {
        def.cooldown_ms
            .iter()
            .filter(|ms| ms.0 > 0)
            .map(|ms| ms_to_tenths(ms.0))
            .collect()
    } else {
        def.cooldown
            .iter()
            .copied()
            .filter(|&t| t > 0)
            .map(|t| ticks_to_tenths(t, rate))
            .collect()
    };
    if cooldown_tenths.len() > 1 && cooldown_tenths.iter().all(|&v| v == cooldown_tenths[0]) {
        cooldown_tenths.truncate(1);
    }
    (mana, cooldown_tenths)
}

/// In how many ticks a charge of an ability comes back to `unit`, for one that gets them back by itself.
pub(super) fn charge_period(
    ability: &dotaoss_proto::AbilityView,
    unit: &UnitView,
    bonus_ctx: &HeroBonusContext,
    rate: TickRate,
) -> Option<u32> {
    let spec = dotaoss_core::ability_charges::ability_charge_spec(ability.id)?;
    let level = usize::from(ability.level?.checked_sub(1)?);
    let def = dotaoss_core::ability_def(ability.id)?;
    let cooldown = || {
        let values = ability_data(def.key)?.values.iter();
        let mut named = values.filter(|value| value.name.eq_ignore_ascii_case("abilitycooldown"));
        named.next()
    };
    let millis = match spec.restore.map(|restore| restore.value).or_else(cooldown) {
        Some(value) => u32::try_from(eval_ability_value_at(value, level, bonus_ctx).0).ok()?,
        None => def.cooldown_ms.get(level).or(def.cooldown_ms.last())?.0,
    };
    let ticks = rate.ticks(dotaoss_proto::GameSpan::from_millis(millis));
    let pace = unit
        .cast_rates
        .map_or(rules::NOMINAL_BP, |(cooldown, _)| cooldown);
    Some(dotaoss_core::cooldown_after(ticks.count(), pace))
}

/// What a hero has in the slot of the neutral item, with its enchantment.
fn neutral_item(
    ui: &Ui,
    held: &NeutralEquipmentView,
    rate: TickRate,
    art: &TooltipArt<'_>,
) -> Option<hud::NeutralItem> {
    let tier = super::neutrals::tier_of(held)?;
    let first = dotaoss_core::neutral_artifact_tier(held.artifact)?;
    let told = |id, level, mana| {
        let mut item = item_details(ui, ItemQuery::held(id, mana), rate, art)?;
        super::neutrals::at_level(&mut item, level);
        Some(item)
    };
    let enchantment = held.enchantment.as_ref();
    let enchantment = enchantment.and_then(|it| told(it.item, it.level, None));
    Some(hud::NeutralItem {
        part: match enchantment {
            Some(_) => hud::NeutralPart::Whole,
            None => hud::NeutralPart::Artifact,
        },
        tier,
        item: told(held.artifact, tier - first + 1, held.mana_cost)?,
        enchantment,
    })
}

/// Half of a neutral item, as the shop has it.
fn neutral_product(
    ui: &Ui,
    shelf: hud::NeutralShelf,
    item: ItemId,
    rate: TickRate,
    art: &TooltipArt<'_>,
) -> Option<hud::NeutralItem> {
    let level = dotaoss_core::neutral_enchantment_level(shelf.tier, item);
    let mut item = item_details(ui, ItemQuery::held(item, None), rate, art)?;
    super::neutrals::at_level(&mut item, level.unwrap_or(1));
    Some(hud::NeutralItem {
        part: shelf.part,
        tier: shelf.tier,
        item,
        enchantment: None,
    })
}

struct ItemQuery {
    id: ItemId,
    level: Option<u16>,
    current_mana: Option<i32>,
    aim: Option<Aim>,
    player_gold: Option<i32>,
    from_shop: bool,
}

impl ItemQuery {
    /// An item that nobody would buy.
    fn held(id: ItemId, current_mana: Option<i32>) -> Self {
        Self {
            id,
            level: None,
            current_mana,
            aim: None,
            player_gold: None,
            from_shop: false,
        }
    }
}

/// How an ability or an item is used. What is never cast has no aim.
fn cast_kind(behavior: Behavior, aim: Option<Aim>) -> &'static str {
    let Some(aim) = aim else {
        return "DOTA_ToolTip_Ability_Passive";
    };
    if behavior.has(Behavior::CHANNELLED) {
        return "DOTA_ToolTip_Ability_Channeled";
    }
    if behavior.has(Behavior::TOGGLE) {
        return "DOTA_ToolTip_Ability_Toggle";
    }
    match aim {
        Aim::Own => "DOTA_ToolTip_Ability_NoTarget",
        Aim::Unit | Aim::Tree | Aim::Building => "DOTA_ToolTip_Ability_Target",
        Aim::Point | Aim::Vector => "DOTA_ToolTip_Ability_Point",
    }
}

/// How the texts of the game name the units that a script lets a thing affect.
fn affected_units(team: Option<TargetTeam>, types: UnitTargets) -> Option<&'static str> {
    let has_trees = types.has(UnitTargets::TREE);
    let kinds = [UnitTargets::HERO, UnitTargets::CREEP, UnitTargets::BUILDING];
    let units = match (team?, kinds.map(|kind| types.has(kind))) {
        (TargetTeam::Enemy, [true, true, _]) if has_trees => "TreesAndEnemyUnits",
        (TargetTeam::Enemy, [true, true, true]) => "EnemyUnitsAndBuildings",
        (TargetTeam::Enemy, [true, true, false]) => "EnemyUnits",
        (TargetTeam::Enemy, [true, false, true]) => "EnemyHeroesAndBuildings",
        (TargetTeam::Enemy, [true, false, false]) => "EnemyHero",
        (TargetTeam::Enemy, [false, true, _]) => "EnemyCreeps",
        (TargetTeam::Enemy, [false, false, _]) => "Enemy",
        (TargetTeam::Friendly, [true, true, true]) => "AlliedUnitsAndBuildings",
        (TargetTeam::Friendly, [true, true, false]) => "AlliedUnits",
        (TargetTeam::Friendly, [true, false, true]) => "AlliedHeroesAndBuildings",
        (TargetTeam::Friendly, [true, false, false]) => "AlliedHeroes",
        (TargetTeam::Friendly, [false, true, _]) => "AlliedCreeps",
        (TargetTeam::Friendly, [false, false, _]) => "Allies",
        (TargetTeam::Both, [true, true, _]) => "Units",
        (TargetTeam::Both, [true, false, _]) => "All_Heroes",
        (TargetTeam::Custom, _) if has_trees => "Trees",
        (TargetTeam::Both | TargetTeam::Custom, _) => return None,
    };
    Some(units)
}

fn item_details(
    ui: &Ui,
    q: ItemQuery,
    rate: TickRate,
    art: &TooltipArt<'_>,
) -> Option<hud::Details> {
    let def = dotaoss_core::item_def(q.id)?;
    let prefix = format!("DOTA_Tooltip_ability_{}", def.key);
    let name = opt_token(ui, &prefix)?;
    let description = opt_token(ui, &format!("{prefix}_Description"));
    let lore = opt_token(ui, &format!("{prefix}_Lore"));
    let affected = affected_units(def.target_team, def.target_types);
    let mut mana = Vec::new();
    let cost_mana = q.current_mana.unwrap_or(def.mana_cost);
    if cost_mana > 0 {
        mana.push(cost_mana.min(i32::from(u16::MAX)) as u16);
    }
    let mut cooldown_tenths = Vec::new();
    if def.cooldown > 0 {
        cooldown_tenths.push(ticks_to_tenths(def.cooldown, rate));
    }
    let specials = item_specials_from_core(q.id, rate, &mana, &cooldown_tenths);
    let cost = (def.cost > 0).then_some(def.cost);
    let gold_deficit = if q.from_shop {
        cost.zip(q.player_gold)
            .and_then(|(c, g)| (c > g).then_some(c - g))
    } else {
        None
    };
    Some(hud::Details {
        name: Some(name),
        level: q.level.filter(|&n| n > 0),
        icon: art.item_icons.get(&q.id).cloned(),
        description,
        has_scepter: false,
        scepter_description: None,
        scepter_specials: Vec::new(),
        has_shard: false,
        shard_description: None,
        shard_specials: Vec::new(),
        lore,
        cast_type: opt_token(ui, cast_kind(def.behavior, q.aim.or(def.aim))),
        target_type: affected
            .and_then(|units| opt_token(ui, &format!("DOTA_ToolTip_Targeting_{units}"))),
        immunity: None,
        dispel: None,
        breakable: false,
        cast_range: u16::try_from(def.cast_range)
            .ok()
            .filter(|&range| range > 0),
        notes: notes(ui, &prefix, def.behavior.has(Behavior::ROOT_DISABLES)),
        shows_notes: art.alt_held,
        mana,
        cooldown_tenths,
        cost,
        available_main_shop: q.from_shop && cost.is_some() && !def.secret_shop,
        available_secret_shop: q.from_shop && cost.is_some() && def.secret_shop,
        gold_deficit,
        specials,
        upgrades: Vec::new(),
    })
}

struct BuffQuery<'a> {
    frame: &'a WorldFrame<'a>,
    panel: PanelId,
    unit: &'a UnitView,
    harmful: bool,
    index: usize,
}

fn buff_tooltip(ui: &Ui, q: BuffQuery<'_>, rate: TickRate) -> Option<hud::Tooltip> {
    let shown = super::bar::effects(q.unit, q.frame.orbs()).into_iter();
    let shown = shown.filter_map(|effect| Some((effect, dotaoss_core::effect_def(effect.id)?)));
    let (effect, def) = shown
        .filter(|(_, def)| def.harmful == q.harmful)
        .nth(q.index)?;
    let caster = effect
        .caster
        .and_then(|cid| q.frame.unit(cid))
        .map(|u| u.observation());
    let base = format!("DOTA_Tooltip_{}", def.key);
    let (name, description) = match (
        opt_token(ui, &base),
        opt_token(ui, &format!("{base}_Description")),
    ) {
        (Some(n), Some(d)) => (n, d),
        (n, d) => {
            let fallback_prefix =
                effect.inflictor.and_then(|inf| match inf {
                    Inflictor::Ability(ab) => dotaoss_core::ability_def(ab)
                        .map(|a| format!("DOTA_Tooltip_ability_{}", a.key)),
                    Inflictor::Item(it) => dotaoss_core::item_def(it)
                        .map(|i| format!("DOTA_Tooltip_ability_{}", i.key)),
                    _ => None,
                });
            let name = n.or_else(|| fallback_prefix.as_deref().and_then(|p| opt_token(ui, p)))?;
            let desc = d
                .or_else(|| {
                    fallback_prefix
                        .as_deref()
                        .and_then(|p| opt_token(ui, &format!("{p}_Description")))
                })
                .unwrap_or_else(|| name.clone());
            (name, desc)
        }
    };
    let (inflictor_key, level) = resolve_effect_inflictor(def.key, effect, q.unit, caster);
    let mut specials = Vec::new();
    if let Some(key) = inflictor_key {
        let caster_ctx = HeroBonusContext::from_views(q.frame, None, caster.or(Some(q.unit)));
        if let Some(item_id) = dotaoss_core::item_by_key(key) {
            specials = item_specials_from_core(item_id, rate, &[], &[]);
        } else {
            specials = ability_specials_from_core(key, &caster_ctx, &[], &[]);
        }
    }
    if let Some(raw_desc) = ui.locale().get(&description) {
        synthesize_modifier_properties(raw_desc, q.unit, caster, effect, level, &mut specials);
    }
    let seconds = effect.ticks_left.map(|t| ticks_to_secs(t.count(), rate));
    Some(hud::Tooltip {
        target: target(ui, q.panel)?,
        side: edge(ui, q.panel, q.panel, hud::Edge::Right),
        body: hud::TooltipBody::Buff {
            name,
            description,
            seconds,
            level,
            specials,
        },
    })
}

fn ability_level_on(unit: &UnitView, ab: AbilityId) -> Option<u16> {
    unit.abilities
        .iter()
        .find(|a| a.id == ab)
        .and_then(|a| a.level)
        .map(u16::from)
        .filter(|&l| l > 0)
}

fn resolve_effect_inflictor(
    effect_key: &str,
    effect: &EffectView,
    unit: &UnitView,
    caster: Option<&UnitView>,
) -> (Option<&'static str>, Option<u16>) {
    let find_ab_level = |ab: AbilityId| {
        caster
            .and_then(|c| ability_level_on(c, ab))
            .or_else(|| ability_level_on(unit, ab))
            .or(Some(1))
    };
    match effect.inflictor {
        Some(Inflictor::Ability(ab)) => {
            return (
                dotaoss_core::ability_def(ab).map(|a| a.key),
                find_ab_level(ab),
            );
        }
        Some(Inflictor::Item(it)) => {
            return (dotaoss_core::item_def(it).map(|i| i.key), Some(1));
        }
        _ => {}
    }
    if let Some(EffectSource::Item(it)) = effect_source(effect.id) {
        return (dotaoss_core::item_def(it).map(|i| i.key), Some(1));
    }
    let stem = super::modifier_stem(effect_key);
    let mut candidate = stem;
    loop {
        if let Some(ab) = AbilityId::from_key(candidate)
            && let Some(adef) = dotaoss_core::ability_def(ab)
        {
            return (Some(adef.key), find_ab_level(ab));
        }
        if let Some(it) = dotaoss_core::item_by_key(candidate)
            .or_else(|| dotaoss_core::item_by_key(&format!("item_{candidate}")))
            && let Some(idef) = dotaoss_core::item_def(it)
        {
            return (Some(idef.key), Some(1));
        }
        if let Some(data) = ability_data(candidate) {
            return (Some(data.key), Some(1));
        }
        let Some((prefix, _)) = candidate.rsplit_once('_') else {
            break;
        };
        candidate = prefix;
    }
    (None, None)
}

fn format_dec(dec: Dec) -> String {
    let raw = dec.0;
    let neg = raw < 0;
    let mag = raw.unsigned_abs();
    let whole = mag / 1000;
    let frac = mag % 1000;
    let sign = if neg && mag > 0 { "-" } else { "" };
    if frac == 0 {
        format!("{sign}{whole}")
    } else if frac.is_multiple_of(100) {
        format!("{sign}{whole}.{}", frac / 100)
    } else if frac.is_multiple_of(10) {
        format!("{sign}{whole}.{:02}", frac / 10)
    } else {
        format!("{sign}{whole}.{frac:03}")
    }
}

fn format_hundredths(hundredths: i64) -> String {
    let neg = hundredths < 0;
    let mag = hundredths.unsigned_abs();
    let whole = mag / 100;
    let frac = mag % 100;
    let sign = if neg && mag > 0 { "-" } else { "" };
    if frac == 0 {
        format!("{sign}{whole}")
    } else if frac.is_multiple_of(10) {
        format!("{sign}{whole}.{}", frac / 10)
    } else {
        format!("{sign}{whole}.{frac:02}")
    }
}

fn is_metadata_special(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("ability")
        || matches!(
            lower.as_str(),
            "duration"
                | "cast_point"
                | "cast_range"
                | "cooldown"
                | "mana_cost"
                | "should_stack"
                | "linkedspecialbonus"
        )
}

fn special_value_at(
    specials: &[SpecialValue],
    level: Option<u16>,
    needles: &[&str],
) -> Option<String> {
    let idx = level
        .and_then(|l| usize::from(l).checked_sub(1))
        .unwrap_or(0);
    for needle in needles {
        if let Some(sv) = specials.iter().find(|s| {
            !is_metadata_special(&s.name)
                && s.name.to_ascii_lowercase().contains(needle)
                && !s.levels.is_empty()
        }) {
            let chosen = sv.levels.get(idx).or_else(|| sv.levels.last())?;
            return Some(chosen.as_ref().to_string());
        }
    }
    None
}

fn parse_i32_prefix(raw: &str) -> Option<i32> {
    let trimmed = raw.trim().trim_end_matches('%');
    let head = trimmed.split('.').next()?;
    head.parse::<i32>().ok()
}

fn build_effect_laying(
    unit: &UnitView,
    caster: Option<&UnitView>,
    effect: &EffectView,
    harmful: bool,
    level: Option<u16>,
) -> Laying<'static> {
    let rank = level
        .and_then(|l| usize::from(l).checked_sub(1))
        .unwrap_or(0);
    let stacks = effect.stacks.unwrap_or(1).clamp(1, u32::from(u16::MAX)) as u16;
    let on_caster = effect.caster.map_or(!harmful, |cid| cid == unit.id);
    let wearer_str_tenths = ((i64::from(unit.attributes.strength.raw) * 10) >> 16) as i32;
    let wearer_health = if unit.max_hp > 0 {
        Fixed::from_raw(((i64::from(unit.hp.max(0)) << 16) / i64::from(unit.max_hp)) as i32)
    } else {
        Fixed::ONE
    };
    let mut laying = Laying::unbonused(rank)
        .with_stacks(stacks)
        .with_on_caster(on_caster)
        .with_wearer_mana(Fixed::from_int(unit.mana), Fixed::from_int(unit.max_mana))
        .with_wearer_strength(wearer_str_tenths)
        .with_wearer_health(wearer_health)
        .with_wearer_attributes(unit.attributes, unit.primary)
        .with_wearer_armor(unit.armor);
    if let Some(c) = caster {
        laying = laying
            .with_caster_agility(c.attributes.agility.to_int())
            .with_caster_level(i32::from(c.level));
    }
    if let (Some(left), Some(total)) = (effect.ticks_left, effect.ticks_total)
        && !total.is_zero()
    {
        laying = laying.with_age(total.saturating_sub(left).count(), total.count());
    }
    match effect_source(effect.id) {
        Some(EffectSource::Item(item_id)) => {
            let held = caster
                .into_iter()
                .chain(core::iter::once(unit))
                .flat_map(|u| u.items.iter().flatten())
                .find(|it| it.id == item_id);
            let item_level = held.map_or(1, |it| it.level.max(1));
            let item_charges = held.and_then(|it| it.charges).unwrap_or(1);
            laying = laying.with_item(item_id, item_level, item_charges);
        }
        Some(EffectSource::Neutral(na)) => {
            laying = laying.with_neutral(na, (rank + 1).min(usize::from(u8::MAX)) as u8);
        }
        None => {}
    }
    laying
}

fn effect_stat_hundredths(prop: &str, s: &EffectStat) -> Option<i64> {
    let d = &s.delta;
    let fx100 = |f: Fixed| (i64::from(f.raw) * 100) >> 16;
    let val = match prop {
        "MOVESPEED_BONUS_PERCENTAGE" => {
            i64::from(d.move_speed_pct) * 100 + i64::from(d.move_speed_bp) + fx100(s.pace)
        }
        "MOVESPEED_BONUS_CONSTANT" => i64::from(d.move_speed) * 100,
        "ATTACKSPEED_BONUS_CONSTANT" => i64::from(d.attack_speed) * 100 + fx100(s.attack_speed),
        "PHYSICAL_ARMOR_BONUS" => i64::from(d.armor_tenths) * 10,
        "PHYSICAL_ARMOR_TOTAL_PERCENTAGE" => i64::from(d.total_armor_pct) * 100,
        "PREATTACK_BONUS_DAMAGE" => i64::from(d.damage) * 100,
        "BASEDAMAGEOUTGOING_PERCENTAGE" => i64::from(d.damage_pct) * 100,
        "DAMAGEOUTGOING_PERCENTAGE" | "TOTALDAMAGEOUTGOING_PERCENTAGE" => {
            i64::from(d.outgoing_damage_pct) * 100
        }
        "INCOMING_DAMAGE_PERCENTAGE" => {
            i64::from(d.incoming_damage_pct) * 100 + i64::from(d.incoming_damage_bp)
        }
        "HEALTH_REGEN_CONSTANT" => {
            i64::from(d.hp_regen_tenths) * 10 + i64::from(d.hp_regen_hundredths) + fx100(s.hp_regen)
        }
        "HEALTH_REGEN_PERCENTAGE" => i64::from(d.hp_regen_pct),
        "MANA_REGEN_CONSTANT" | "MANA_REGEN_TOTAL_PERCENTAGE" => i64::from(d.mana_regen_hundredths),
        "MAGICAL_RESISTANCE_BONUS" | "MAGICAL_RESISTANCE_DECREPIFY_UNIQUE" => {
            i64::from(d.magic_resist_pct) * 100 + i64::from(s.magic_resist_bp)
        }
        "STATUS_RESISTANCE_STACKING" | "STATUS_RESISTANCE_CASTER" => {
            i64::from(d.status_resist_pct) * 100
        }
        "SLOW_RESISTANCE_STACKING" => i64::from(s.slow_resist_bp),
        "STATS_STRENGTH_BONUS" | "EXTRA_STRENGTH_BONUS" => {
            i64::from(d.str_tenths) * 10 + fx100(s.strength)
        }
        "STATS_AGILITY_BONUS" => i64::from(d.agi_tenths) * 10 + fx100(s.agility),
        "STATS_INTELLECT_BONUS" => i64::from(d.int_tenths) * 10,
        "ATTACK_RANGE_BONUS" => i64::from(d.attack_range) * 100,
        "CAST_RANGE_BONUS" => i64::from(d.cast_range) * 100,
        "EVASION_CONSTANT" => i64::from(d.evasion_pct) * 100,
        "SPELL_AMPLIFY_PERCENTAGE" => i64::from(d.spell_amp_pct) * 100,
        "HEAL_AMPLIFY_PERCENTAGE_TARGET" | "RESTORATION_AMPLIFICATION" => {
            i64::from(d.heal_amp_pct) * 100 - i64::from(s.restoration_cut_bp)
        }
        "HEAL_AMPLIFY_PERCENTAGE_SOURCE" => i64::from(d.outgoing_heal_amp_pct) * 100,
        "HP_REGEN_AMPLIFY_PERCENTAGE" => i64::from(d.hp_regen_amp_pct) * 100,
        _ => return None,
    };
    (val != 0).then_some(val)
}

fn clause_implies_magnitude(raw_desc: &str, token_start: usize) -> bool {
    let prefix = &raw_desc[..token_start];
    let clause_start = prefix.rfind(['.', ',', ';', '\n']).map_or(0, |pos| pos + 1);
    let clause = prefix[clause_start..].to_ascii_lowercase();
    clause.contains("reduc")
        || clause.contains("slow")
        || clause.contains("decreas")
        || clause.contains("lower")
        || clause.contains("less ")
        || clause.contains("lost")
        || clause.contains("penalt")
        || clause.contains("minus")
}

fn tooltip_context_needles(
    raw_desc: &str,
    token_start: usize,
    token_end: usize,
) -> &'static [&'static str] {
    let lo = raw_desc[..token_start]
        .rfind(['.', '\n'])
        .map_or(0, |pos| pos + 1);
    let hi = raw_desc[token_end..]
        .find(['.', '\n'])
        .map_or(raw_desc.len(), |rel| token_end + rel);
    let ctx = raw_desc[lo..hi].to_ascii_lowercase();
    if ctx.contains("damage per second") || ctx.contains("per second") && ctx.contains("damage") {
        &["damage_per_second", "burn_damage", "dps", "damage"]
    } else if ctx.contains("damage") {
        &["damage_per_second", "bonus_damage", "damage"]
    } else if ctx.contains("armor") {
        &["bonus_armor", "armor_reduction", "armor"]
    } else if ctx.contains("slow") || ctx.contains("movement speed") || ctx.contains("move speed") {
        &["slow", "move_speed", "movespeed", "speed"]
    } else if ctx.contains("attack speed") {
        &["attack_speed", "attackspeed"]
    } else if ctx.contains("block") || ctx.contains("barrier") || ctx.contains("shield") {
        &["block", "barrier", "shield"]
    } else if ctx.contains("health") || ctx.contains("regen") || ctx.contains("heal") {
        &["hp_regen", "health_regen", "heal", "health"]
    } else if ctx.contains("mana") {
        &["mana_regen", "mana"]
    } else {
        &[]
    }
}

fn synthesize_modifier_properties(
    raw_desc: &str,
    unit: &UnitView,
    caster: Option<&UnitView>,
    effect: &EffectView,
    level: Option<u16>,
    specials: &mut Vec<SpecialValue>,
) {
    let harmful = dotaoss_core::effect_def(effect.id).is_some_and(|d| d.harmful);
    let laying = build_effect_laying(unit, caster, effect, harmful, level);
    let stat = effect_stat(effect.id, &laying);

    let bytes = raw_desc.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        let token_pos = i;
        let start = i + 1;
        let Some(rel_end) = bytes[start..].iter().position(|&b| b == b'%') else {
            break;
        };
        let end = start + rel_end;
        i = end + 1;
        if end == start {
            continue;
        }
        let token = &raw_desc[start..end];
        let body = token
            .strip_prefix(['d', 'D', 'f', 'F'])
            .filter(|r| {
                r.len() > "MODIFIER_PROPERTY_".len()
                    && r[.."MODIFIER_PROPERTY_".len()].eq_ignore_ascii_case("MODIFIER_PROPERTY_")
            })
            .unwrap_or(token);
        if body.len() <= "MODIFIER_PROPERTY_".len()
            || !body[.."MODIFIER_PROPERTY_".len()].eq_ignore_ascii_case("MODIFIER_PROPERTY_")
        {
            continue;
        }
        let key_lower = body.to_ascii_lowercase();
        if specials
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&key_lower))
        {
            continue;
        }
        let prop = &body["MODIFIER_PROPERTY_".len()..].to_ascii_uppercase();
        let resolved: String =
            if let Some(h) = stat.as_ref().and_then(|s| effect_stat_hundredths(prop, s)) {
                let shaped = if h < 0 && clause_implies_magnitude(raw_desc, token_pos) {
                    -h
                } else {
                    h
                };
                format_hundredths(shaped)
            } else {
                resolve_modifier_fallback(
                    prop,
                    ModifierFallbackCtx {
                        raw_desc,
                        token_pos,
                        token_end: end + 1,
                        unit,
                        effect,
                        harmful,
                        level,
                    },
                    specials,
                )
            };
        specials.push(SpecialValue {
            name: Arc::from(key_lower),
            levels: alloc::vec![Arc::from(resolved)],
        });
    }
}

struct ModifierFallbackCtx<'a> {
    raw_desc: &'a str,
    token_pos: usize,
    token_end: usize,
    unit: &'a UnitView,
    effect: &'a EffectView,
    harmful: bool,
    level: Option<u16>,
}

fn resolve_modifier_fallback(
    prop: &str,
    ctx: ModifierFallbackCtx<'_>,
    specials: &[SpecialValue],
) -> String {
    let ModifierFallbackCtx {
        raw_desc,
        token_pos,
        token_end,
        unit,
        effect,
        harmful,
        level,
    } = ctx;
    match prop {
        "STATS_STRENGTH_BONUS" | "EXTRA_STRENGTH_BONUS" => {
            if let Some(pct_str) = special_value_at(
                specials,
                level,
                &["armor_pct_as_strength", "strength_per_armor"],
            ) && let Some(pct) = parse_i32_prefix(&pct_str)
            {
                let bonus =
                    ((i64::from(unit.armor.raw).max(0) * i64::from(pct)) / 100 + 32768) >> 16;
                bonus.to_string()
            } else {
                special_value_at(
                    specials,
                    level,
                    &["bonus_strength", "strength_bonus", "strength", "all_stats"],
                )
                .unwrap_or_else(|| effect.stacks.unwrap_or(0).to_string())
            }
        }
        "STATS_AGILITY_BONUS" => {
            special_value_at(specials, level, &["bonus_agility", "agility", "all_stats"])
                .unwrap_or_else(|| effect.stacks.unwrap_or(0).to_string())
        }
        "STATS_INTELLECT_BONUS" => special_value_at(
            specials,
            level,
            &[
                "bonus_intellect",
                "bonus_intelligence",
                "intellect",
                "all_stats",
            ],
        )
        .unwrap_or_else(|| effect.stacks.unwrap_or(0).to_string()),
        "PHYSICAL_ARMOR_BONUS" => special_value_at(
            specials,
            level,
            &[
                "armor_reduction",
                "bonus_armor",
                "armor_bonus",
                "armor_debuff",
                "armor",
            ],
        )
        .or_else(|| effect.stacks.map(|s| s.to_string()))
        .unwrap_or_else(|| "0".to_string()),
        "HEALTH_REGEN_CONSTANT" => special_value_at(
            specials,
            level,
            &["bonus_hp_regen", "health_regen", "hp_regen", "regen"],
        )
        .or_else(|| effect.stacks.map(|s| s.to_string()))
        .unwrap_or_else(|| "0".to_string()),
        "HEALTH_REGEN_PERCENTAGE" => special_value_at(
            specials,
            level,
            &["hp_regen_pct", "health_regen_pct", "regen_pct", "heal_pct"],
        )
        .unwrap_or_else(|| "0".to_string()),
        "MANA_REGEN_TOTAL_PERCENTAGE" | "MANA_REGEN_CONSTANT" => {
            special_value_at(specials, level, &["mana_regen_pct", "mana_regen"])
                .unwrap_or_else(|| "0".to_string())
        }
        "TOOLTIP" | "TOOLTIP2" => {
            let ctx_needles = tooltip_context_needles(raw_desc, token_pos, token_end);
            special_value_at(specials, level, ctx_needles)
                .or_else(|| effect.stacks.map(|s| s.to_string()))
                .or_else(|| {
                    let idx = level
                        .and_then(|l| usize::from(l).checked_sub(1))
                        .unwrap_or(0);
                    specials
                        .iter()
                        .find(|s| !is_metadata_special(&s.name) && !s.levels.is_empty())
                        .and_then(|s| s.levels.get(idx).or_else(|| s.levels.last()))
                        .map(|v| v.as_ref().to_string())
                })
                .unwrap_or_else(|| "0".to_string())
        }
        _ => {
            let needles: &[&str] = if prop.contains("MOVESPEED") {
                if harmful {
                    &[
                        "movespeed_slow",
                        "movement_slow",
                        "move_speed_slow",
                        "slow",
                        "move_speed",
                        "movespeed",
                        "speed",
                    ]
                } else {
                    &[
                        "bonus_move_speed",
                        "bonus_movespeed",
                        "bonus_speed",
                        "movespeed_bonus",
                        "move_speed",
                        "movespeed",
                        "speed",
                    ]
                }
            } else if prop.contains("ATTACKSPEED") {
                if harmful {
                    &[
                        "attack_speed_slow",
                        "attackspeed_slow",
                        "attack_slow",
                        "attack_speed",
                        "attackspeed",
                    ]
                } else {
                    &[
                        "bonus_attack_speed",
                        "bonus_attackspeed",
                        "attack_speed",
                        "attackspeed",
                        "bonus_as",
                    ]
                }
            } else if prop.contains("SPELL_AMPLIFY") {
                &["spell_amp", "spell_amplify", "bonus_spell_amp"]
            } else if prop.contains("DAMAGE") {
                &[
                    "incoming_damage",
                    "damage_reduction",
                    "bonus_damage",
                    "damage_pct",
                    "damage",
                ]
            } else if prop.contains("MAGICAL_RESISTANCE") {
                &["magic_resist", "magical_resist", "bonus_magic"]
            } else if prop.contains("STATUS_RESISTANCE") {
                &["status_resist"]
            } else if prop.contains("SLOW_RESISTANCE") {
                &["slow_resist"]
            } else if prop.contains("EVASION") {
                &["evasion"]
            } else if prop.contains("RANGE") {
                &["range"]
            } else if prop.contains("COOLDOWN") {
                &["cooldown"]
            } else if prop.contains("HEALTH") {
                &["health", "hp"]
            } else if prop.contains("MANA") {
                &["mana"]
            } else {
                &[]
            };
            special_value_at(specials, level, needles)
                .or_else(|| effect.stacks.map(|s| s.to_string()))
                .unwrap_or_else(|| "0".to_string())
        }
    }
}

fn topbar_tooltip(
    ui: &Ui,
    frame: &WorldFrame<'_>,
    panel: PanelId,
    index: usize,
    rate: TickRate,
    art: &TooltipArt<'_>,
) -> Option<hud::Tooltip> {
    let (team, team_idx) = if index < 5 {
        (dotaoss_proto::Team::Radiant, index)
    } else {
        (dotaoss_proto::Team::Dire, index - 5)
    };
    let p = frame
        .players()
        .iter()
        .filter(|row| row.team == team)
        .nth(team_idx)?;
    let enemy = matches!(frame.perspective(), crate::api::Perspective::Team(vt) if vt != p.team);
    let hovered = ui.hovered();
    let ult_panel = ui.resolve(panel, "TopBarUltIndicator").ok();
    let over_ult = ult_panel.is_some_and(|u| {
        let mut cur = hovered;
        while let Some(id) = cur {
            if id == u {
                return true;
            }
            if id == panel {
                break;
            }
            cur = ui.panel(id).ok().and_then(|row| row.parent);
        }
        false
    });
    if over_ult && !enemy {
        let hero_unit = frame.hero(p.slot).map(|h| h.observation());
        let abilities = hero_unit
            .map(|u| u.abilities.as_slice())
            .or_else(|| p.kit.as_ref().map(|k| k.abilities.as_slice()))?;
        let ult = super::ultimate(abilities)?;
        if ult.level.unwrap_or(0) > 0 {
            let bonus_ctx = HeroBonusContext::from_views(frame, Some(p), hero_unit);
            let details = ability_details(
                ui,
                AbilityQuery {
                    id: ult.id,
                    level: ult.level.map(u16::from),
                    current_mana: ult.mana_cost,
                    aim: ult.aim,
                    passive: ult.passive,
                },
                rate,
                art.ability_icons,
                &bonus_ctx,
            )?;
            let anchor = ult_panel.unwrap_or(panel);
            return Some(hud::Tooltip {
                target: target(ui, anchor)?,
                side: edge(ui, anchor, anchor, hud::Edge::Below),
                body: hud::TooltipBody::Ability(details),
            });
        }
    }
    let hero_def = dotaoss_core::hero_def(p.hero)?;
    let text = opt_token(ui, hero_def.key)?;
    let anchor = ui.resolve(panel, "HeroImage").unwrap_or(panel);
    Some(hud::Tooltip {
        target: target(ui, anchor)?,
        side: edge(ui, anchor, anchor, hud::Edge::Below),
        body: hud::TooltipBody::Text {
            title: None,
            text,
            style_class: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::{
        AbilityView, ActivityView, Angle, Attributes, EffectId, EntityId, GameSpan, SlotId,
        StatusFlags, Team, Ticks, UnitKind, Vec2,
    };

    fn test_unit(id: u32, abilities: Vec<AbilityView>) -> UnitView {
        UnitView {
            id: EntityId::new(id, 0),
            kind: UnitKind::Hero,
            team: Team::Radiant,
            pos: Vec2::ZERO,
            facing: Angle::default(),
            hp: 700,
            max_hp: 1000,
            mana: 250,
            max_mana: 400,
            move_speed: Fixed::from_int(300),
            attack_damage: 60,
            attack_range: Fixed::from_int(150),
            attack_time: GameSpan::ZERO,
            attack_point: GameSpan::ZERO,
            attack_speed: 100,
            armor: Fixed::from_int(7),
            magic_resist: Fixed::ZERO,
            collision: Fixed::ZERO,
            bound: Fixed::ZERO,
            vision_radius: None,
            true_sight_radius: None,
            statuses: StatusFlags::default(),
            attributes: Attributes::all(20),
            primary: Some(Attribute::Strength),
            hero: None,
            owner: Some(SlotId(0)),
            level: 6,
            abilities,
            items: Vec::new(),
            effects: Vec::new(),
            attack_damage_min: 55,
            attack_damage_max: 65,
            hp_regen: Fixed::from_int(3),
            mana_regen: Fixed::from_int(2),
            town_portal: None,
            neutral_creep: None,
            cast: None,
            queue: Vec::new(),
            status_resist: Fixed::ZERO,
            evasion: Fixed::ZERO,
            seen_by: None,
            hit_health: None,
            vision_grant: None,
            cast_rates: None,
            gathering: None,
            lit_for: None,
            forced: None,
            channel: None,
            creep_tier: None,
            action_phase: None,
            attack_speed_fraction: 0,
            ability_layout_epoch: 0,
            active_item: None,
            controllable_by: None,
            neutral: None,
            is_illusion: false,
            model_team_override: None,
            barriers: Vec::new(),
            activity: ActivityView::default(),
            summoned_by: None,
            control_host: None,
            template: None,
            objective_ready: None,
            deny: None,
        }
    }

    fn effect_view(
        id: EffectId,
        caster: Option<EntityId>,
        inflictor: Option<Inflictor>,
    ) -> EffectView {
        EffectView {
            id,
            ticks_left: None,
            stacks: None,
            caster,
            inflictor,
            ticks_total: None,
            effective_controls: 0,
        }
    }

    #[test]
    fn effect_stat_never_panics_for_any_effect_id_and_matches_authoritative_buff_values() {
        let unit = test_unit(1, Vec::new());
        let props = [
            "MOVESPEED_BONUS_PERCENTAGE",
            "MOVESPEED_BONUS_CONSTANT",
            "ATTACKSPEED_BONUS_CONSTANT",
            "PHYSICAL_ARMOR_BONUS",
            "PREATTACK_BONUS_DAMAGE",
            "HEALTH_REGEN_CONSTANT",
            "HEALTH_REGEN_PERCENTAGE",
            "MANA_REGEN_CONSTANT",
            "MAGICAL_RESISTANCE_BONUS",
            "STATS_STRENGTH_BONUS",
            "STATS_AGILITY_BONUS",
            "STATS_INTELLECT_BONUS",
            "ATTACK_RANGE_BONUS",
            "EVASION_CONSTANT",
            "SPELL_AMPLIFY_PERCENTAGE",
        ];

        // 1. Every live effect in the registry builds a Laying and evaluates without panicking
        //    at levels 1 and 4, and every non-zero EffectStat property synthesizes the exact
        //    authoritative server value (including sign handling in reduction clauses).
        let mut checked_nonzero = 0usize;
        let mut checked_caster_level = 0usize;
        for raw_id in 0..4000u16 {
            let id = EffectId(raw_id);
            let Some(def) = dotaoss_core::effect_def(id) else {
                continue;
            };
            if def.retired || def.hidden {
                continue;
            }
            for lvl in [1u16, 4u16] {
                let ev = effect_view(id, None, None);
                let laying = build_effect_laying(&unit, None, &ev, def.harmful, Some(lvl));
                let Some(stat) = effect_stat(id, &laying) else {
                    continue;
                };
                for prop in props {
                    let Some(expected_h) = effect_stat_hundredths(prop, &stat) else {
                        continue;
                    };
                    let token_name = format!("MODIFIER_PROPERTY_{prop}");
                    let raw_desc = format!("Value: %d{token_name}%");
                    let mut specials = Vec::new();
                    synthesize_modifier_properties(
                        &raw_desc,
                        &unit,
                        None,
                        &ev,
                        Some(lvl),
                        &mut specials,
                    );
                    let synthesized = specials
                        .iter()
                        .find(|s| s.name.eq_ignore_ascii_case(&token_name))
                        .and_then(|s| s.levels.first())
                        .expect("synthesized modifier property");
                    assert_eq!(
                        synthesized.as_ref(),
                        format_hundredths(expected_h),
                        "mismatch for {} lvl {lvl} {}",
                        def.key,
                        prop
                    );
                    checked_nonzero += 1;
                }
            }

            // 2. When an effect is sourced from an ability cast by another unit at level 3,
            //    resolve_effect_inflictor must read the caster's learned ability level (3)
            //    rather than defaulting to the wearer (who doesn't own the ability).
            if checked_caster_level < 32
                && let Some(ab_id) = AbilityId::from_key(crate::ui::modifier_stem(def.key))
                && let Some(ab_def) = dotaoss_core::ability_def(ab_id)
            {
                let caster_ab = AbilityView {
                    id: ab_id,
                    level: Some(3),
                    max_level: 4,
                    cooldown_left: Ticks::ZERO,
                    mana_cost: Some(0),
                    range: Some(800),
                    aim: Aim::Unit,
                    passive: false,
                    on: false,
                    learnable: Some(false),
                    charges: 0,
                    charge_restore_left: Ticks::ZERO,
                    visible: true,
                    enabled: Some(true),
                };
                let caster = test_unit(2, alloc::vec![caster_ab]);
                let wearer = test_unit(3, Vec::new());
                let ev = effect_view(id, Some(caster.id), Some(Inflictor::Ability(ab_id)));
                let (inf_key, lvl) = resolve_effect_inflictor(def.key, &ev, &wearer, Some(&caster));
                assert_eq!(inf_key, Some(ab_def.key));
                assert_eq!(lvl, Some(3));
                checked_caster_level += 1;
            }
        }
        assert!(
            checked_nonzero >= 300,
            "expected >= 300 authoritative EffectStat modifier properties checked across lvl 1 & 4, got {checked_nonzero}"
        );
        assert!(
            checked_caster_level >= 16,
            "expected >= 16 caster!=wearer ability-level lookups checked, got {checked_caster_level}"
        );
    }

    #[test]
    fn fractional_cooldown_formats_tenths_and_whole_seconds() {
        let rate = TickRate::new(30).expect("30 Hz tick rate");
        assert_eq!(ms_to_tenths(500), 5);
        assert_eq!(format_tenths(ms_to_tenths(500)), "0.5");
        assert_eq!(format_tenths(ms_to_tenths(2_500)), "2.5");
        assert_eq!(format_tenths(ms_to_tenths(15_000)), "15");
        assert_eq!(format_tenths(ms_to_tenths(90_000)), "90");
        assert_eq!(format_tenths(ticks_to_tenths(15, rate)), "0.5");
        assert_eq!(format_tenths(ticks_to_tenths(450, rate)), "15");
        assert_eq!(format_tenths(ticks_to_tenths(2_700, rate)), "90");
    }

    #[test]
    fn tooltip_specials_match_dotaoss_core_values_across_levels_and_bonuses() {
        let mut checked_abilities = 0usize;
        let mut checked_plain = 0usize;
        let mut checked_talented = 0usize;
        let mut checked_hero_level_bonus = 0usize;
        let mut checked_scepter_shard = 0usize;

        for hdef in &dotaoss_core::HEROES {
            let Some(hdata) = hero_data(hdef.id) else {
                continue;
            };
            let plain_ctx = HeroBonusContext::default();
            let boosted_ctx = HeroBonusContext {
                hero: Some(hdef.id),
                hero_level: 18,
                learned_talents: Talents { bits: u8::MAX },
                has_scepter: true,
                has_shard: true,
                scepter_option: None,
                shard_option: None,
            };

            for &ab_key in hdata.abilities.iter() {
                if ab_key == "generic_hidden" || ab_key.starts_with("special_bonus_") {
                    continue;
                }
                let Some(ab_data) = ability_data(ab_key) else {
                    continue;
                };
                checked_abilities += 1;

                // Plain (no talents/scepter/shard, hero level 0): every value must match
                // `dotaoss_core::AbilityValue::at(level)` exactly.
                let plain_specials = ability_specials_from_core(ab_key, &plain_ctx, &[], &[]);
                for val in ab_data.values {
                    if val.levels.is_empty() {
                        continue;
                    }
                    let expected_decs: Vec<Dec> =
                        (0..val.levels.len()).map(|lvl| val.at(lvl)).collect();
                    let actual_decs = eval_ability_value_decs(val, &plain_ctx);
                    assert_eq!(
                        actual_decs, expected_decs,
                        "plain eval drifted from dotaoss_core::AbilityValue::at for {ab_key}.{}",
                        val.name
                    );
                    if let Some(sp) = plain_specials
                        .iter()
                        .find(|s| s.name.eq_ignore_ascii_case(val.name))
                    {
                        assert_eq!(
                            sp.levels,
                            format_dec_levels(&expected_decs),
                            "formatted plain tooltip special drifted for {ab_key}.{}",
                            val.name
                        );
                        checked_plain += 1;
                    }
                }

                // Boosted (all hero talents + Scepter + Shard + hero_level=18): values without
                // HeroLevels must match `AbilityValue::talented` exactly; values with HeroLevels
                // must match `dotaoss_core::Lv::held_at_hero_level` numerically across hero levels.
                let boosted_specials = ability_specials_from_core(ab_key, &boosted_ctx, &[], &[]);
                for val in ab_data.values {
                    if val.bonuses.is_empty() {
                        continue;
                    }
                    let has_hero_levels = val
                        .bonuses
                        .iter()
                        .any(|&(_, b)| matches!(b, Bonus::HeroLevels { every, .. } if every > 0));
                    let actual_decs = eval_ability_value_decs(val, &boosted_ctx);
                    if actual_decs.is_empty() {
                        continue;
                    }
                    if has_hero_levels {
                        let bonus_refs: &'static [dotaoss_core::BonusRef] = Box::leak(
                            val.bonuses
                                .iter()
                                .map(|&(k, _)| {
                                    if k == HERO_LEVELUP {
                                        dotaoss_core::BonusRef::HeroLevel
                                    } else if let Some(opt) = upgrade_option(k, SCEPTER_BONUS) {
                                        if opt == 0 {
                                            dotaoss_core::BonusRef::Scepter
                                        } else {
                                            dotaoss_core::BonusRef::scepter_choice(opt)
                                        }
                                    } else if let Some(opt) = upgrade_option(k, SHARD_BONUS) {
                                        if opt == 0 {
                                            dotaoss_core::BonusRef::Shard
                                        } else {
                                            dotaoss_core::BonusRef::shard_choice(opt)
                                        }
                                    } else {
                                        dotaoss_core::BonusRef::talent(
                                            dotaoss_core::BonusRef::NO_SLOT,
                                            k,
                                        )
                                    }
                                })
                                .collect::<Vec<_>>()
                                .into_boxed_slice(),
                        );
                        let lv = dotaoss_core::Lv::new(val, bonus_refs);
                        for test_hero_level in [0_u8, 1, 18, 30] {
                            let lvl_ctx = HeroBonusContext {
                                hero_level: test_hero_level,
                                ..boosted_ctx
                            };
                            for lvl in 0..actual_decs.len() {
                                let got = eval_ability_value_at(val, lvl, &lvl_ctx);
                                let expected =
                                    lv.held_at_hero_level(lvl, test_hero_level, |grantor| {
                                        match grantor {
                                            dotaoss_core::BonusRef::Talent { key, .. } => {
                                                lvl_ctx.holds_bonus(key)
                                            }
                                            dotaoss_core::BonusRef::Scepter => lvl_ctx.has_scepter,
                                            dotaoss_core::BonusRef::Shard => lvl_ctx.has_shard,
                                            dotaoss_core::BonusRef::ScepterChoice(opt) => {
                                                lvl_ctx.has_scepter
                                                    && lvl_ctx.scepter_option == Some(opt.get())
                                            }
                                            dotaoss_core::BonusRef::ShardChoice(opt) => {
                                                lvl_ctx.has_shard
                                                    && lvl_ctx.shard_option == Some(opt.get())
                                            }
                                            dotaoss_core::BonusRef::HeroLevel => false,
                                        }
                                    });
                                assert_eq!(
                                    got, expected,
                                    "HeroLevels eval drifted from dotaoss_core::Lv::held_at_hero_level for {ab_key}.{} lvl={lvl} hero_level={test_hero_level}",
                                    val.name
                                );
                            }
                        }
                        checked_hero_level_bonus += actual_decs.len();
                    } else {
                        for (lvl, &got) in actual_decs.iter().enumerate() {
                            let base = val.talented(lvl, |k| boosted_ctx.holds_bonus(k));
                            assert_eq!(
                                got, base,
                                "talented/upgrade eval drifted from dotaoss_core for {ab_key}.{} lvl {lvl}",
                                val.name
                            );
                            checked_talented += 1;
                        }
                    }
                    if let Some(sp) = boosted_specials
                        .iter()
                        .find(|s| s.name.eq_ignore_ascii_case(val.name))
                    {
                        assert_eq!(
                            sp.levels,
                            format_dec_levels(&actual_decs),
                            "formatted boosted tooltip special drifted for {ab_key}.{}",
                            val.name
                        );
                    }
                    if val
                        .bonuses
                        .iter()
                        .any(|&(k, _)| k.starts_with(SCEPTER_BONUS) || k.starts_with(SHARD_BONUS))
                    {
                        checked_scepter_shard += 1;
                    }
                }
            }
        }
        assert!(
            checked_abilities >= 400,
            "expected >= 400 hero abilities verified against dotaoss_core, got {checked_abilities}"
        );
        assert!(
            checked_plain >= 2000,
            "expected >= 2000 plain AbilityValue specials verified, got {checked_plain}"
        );
        assert!(
            checked_talented >= 500,
            "expected >= 500 talented/scepter/shard AbilityValue evaluations verified, got {checked_talented}"
        );
        assert!(
            checked_hero_level_bonus >= 90,
            "expected >= 90 HeroLevels scaling bonus evaluations verified, got {checked_hero_level_bonus}"
        );
        assert!(
            checked_scepter_shard >= 100,
            "expected >= 100 scepter/shard bonus specials verified, got {checked_scepter_shard}"
        );
    }
}
