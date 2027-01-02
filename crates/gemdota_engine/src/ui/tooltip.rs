//! Hover-driven stock Panorama tooltips built strictly from displayed HUD
//! state, `dotaoss_core` metadata, and mounted stock localization tables.
use super::worth::{Ask, Told, Worth};
use crate::api::{TickRate, WorldFrame};
use crate::values::Growth;
use alloc::{
    boxed::Box, collections::BTreeMap, format, string::String, string::ToString, sync::Arc,
    vec::Vec,
};
use dotaoss_core::{
    AbilityData, AbilityValue, Behavior, Bonus, Dec, Dispel, EffectDef, EffectSource, EffectStat,
    Laying, Lv, Pierces, SCEPTER_BONUS, SHARD_BONUS, TargetTeam, UnitTargets, ability_data,
    effect_source, hero_data, own_agility_share, rules, upgrade_option,
};
use dotaoss_proto::{
    AbilityId, Aim, Attribute, DamageKind, EffectId, EffectView, Fixed, HeroId, Inflictor, ItemId,
    ItemView, NeutralEquipmentView, PlayerView, RuneKind, UnitView,
};
use gemdota_assets::{Aghanim, HeroScriptMeta};
use gemdota_ui::{Image, LocKey, Locale, PanelId, PlayerText, SpecialValue, Target, Ui, hud};

/// Live hero progression state driving dynamic talent, Scepter, Shard, and hero-level
/// tooltip value resolution directly from `dotaoss_core`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeroBonusContext {
    pub growth: Growth,
    /// Disclosed `(cooldown_rate_bp, mana_cost_rate_bp)` of the inspected unit, when non-nominal.
    pub cast_rates: Option<(i32, i32)>,
}

impl HeroBonusContext {
    /// Tooltip context wrapping `growth` with nominal cooldown and mana-cost rates.
    #[must_use]
    pub const fn of_growth(growth: Growth) -> Self {
        Self {
            growth,
            cast_rates: None,
        }
    }

    pub(super) fn from_views(
        frame: &WorldFrame<'_>,
        player: Option<&PlayerView>,
        unit: Option<&UnitView>,
    ) -> Self {
        Self {
            growth: Growth::from_views(frame.shop_view(), player, unit),
            cast_rates: unit.and_then(|u| u.cast_rates()),
        }
    }

    fn cooldown_rate_bp(&self) -> i32 {
        self.cast_rates
            .map_or(rules::NOMINAL_BP, |(cooldown, _)| cooldown)
    }

    fn mana_rate_bp(&self) -> i32 {
        self.cast_rates.map_or(rules::NOMINAL_BP, |(_, mana)| mana)
    }

    /// A hero that has learned nothing and holds nothing.
    pub(super) fn of_hero(hero: HeroId) -> Self {
        Self::of_growth(Growth::of_hero(hero))
    }

    /// A value of an ability of a unit with these bonuses, at a level counted from zero.
    pub(crate) fn value(&self, value: &AbilityValue, level: usize) -> Dec {
        self.growth.eval_at(value, level)
    }

    #[cfg(test)]
    fn holds_bonus(&self, key: &str) -> bool {
        self.growth.holds_bonus(key)
    }
}

pub(super) struct TooltipArt<'a> {
    pub ability_icons: &'a BTreeMap<AbilityId, Image>,
    pub item_icons: &'a BTreeMap<ItemId, Image>,
    /// The icons of what the unit carries, as each item is now.
    pub carried: super::ItemArt<'a>,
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
                current_mana: ability.mana_cost(),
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
                    body: hud::TooltipBody::Neutral(Box::new(neutral_item(
                        ui,
                        held,
                        actor.cast_rates(),
                        rate,
                        art,
                    )?)),
                });
            }
            let item = if index < 9 {
                actor.items.get(index)?.as_ref()?
            } else {
                actor.town_portal.as_ref()?
            };
            let mut details = item_details(
                ui,
                ItemQuery {
                    id: item.id,
                    level: Some(u16::from(item.level)),
                    current_mana: Some(item.mana_cost()),
                    aim: item.aim,
                    player_gold: None,
                    from_shop: false,
                    cast_rates: actor.cast_rates(),
                },
                rate,
                art,
            )?;
            details.icon = art.carried.icon_of(item).cloned();
            tell_rune(ui, &mut details, item, rate);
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
            let player_gold = player.and_then(|p| p.gold()).filter(|_| !art.shop.gives());
            let mut details = item_details(
                ui,
                ItemQuery {
                    id: raw_id,
                    level: Some(1),
                    current_mana: None,
                    aim: None,
                    player_gold,
                    from_shop: true,
                    cast_rates: None,
                },
                rate,
                art,
            )?;
            if let Some(aghanim) = aghanim_of(raw_id)
                && let Some(buyer) = player
            {
                details.upgrades = art.upgrades(ui, rate).for_buyer(buyer.hero, aghanim);
            }
            details.stock = stock_left(frame, player, raw_id);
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
            let total = p.gold().unwrap_or(0);
            let reliable = p.reliable_gold().unwrap_or(0).clamp(0, total.max(0));
            let unreliable = total.saturating_sub(reliable);
            let buyback_cost = p.current_net_worth().map_or(0, dotaoss_core::buyback_cost);
            let death_cost = dotaoss_core::player_death_cost(p).unwrap_or(0);
            let fixed_respawn = frame
                .is_hero_demo()
                .then(|| rate.ticks(dotaoss_core::rules::DEMO_RESPAWN));
            let death_seconds = p.buyback().map_or(0, |bb| {
                let ticks =
                    dotaoss_core::death_time(p.level, bb.respawn_penalty, fixed_respawn, rate);
                ticks_to_secs(ticks.count(), rate)
            });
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
        i64::from(dotaoss_core::MagicResist::of_intelligence(attrs.intelligence).to_basis_points()),
        10,
    );

    hud::UnitDamageArmor {
        is_hero,
        primary,
        attack_speed: unit.attack_speed.to_int(),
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

fn ticks_to_ms(ticks: u32, rate: TickRate) -> u32 {
    let hz = u64::from(rate.per_second());
    ((u64::from(ticks) * 1000 + hz / 2) / hz).min(u64::from(u32::MAX)) as u32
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

fn scaled_ms_to_tenths(ms: u32, cooldown_rate_bp: i32) -> u32 {
    if ms == 0 {
        return 0;
    }
    let scaled_ms = if cooldown_rate_bp == rules::NOMINAL_BP {
        ms
    } else {
        dotaoss_core::cooldown_after(ms, cooldown_rate_bp)
    };
    ms_to_tenths(scaled_ms)
}

fn scaled_mana(base: i32, mana_rate_bp: i32) -> i32 {
    if base <= 0 {
        return 0;
    }
    if mana_rate_bp == rules::NOMINAL_BP {
        base
    } else {
        dotaoss_core::cost_after(base, mana_rate_bp).max(0)
    }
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
    ctx.growth.eval_at(val, level)
}

fn eval_ability_value_decs(val: &AbilityValue, ctx: &HeroBonusContext) -> Vec<Dec> {
    ctx.growth.eval_levels(val)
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
    let upgrade_prefix = if is_scepter {
        SCEPTER_BONUS
    } else {
        SHARD_BONUS
    };
    let mut upgraded = *base_ctx;
    let option = ability_data(key).and_then(|data| {
        data.values
            .iter()
            .flat_map(|val| val.bonuses)
            .find_map(|&(bkey, _)| upgrade_option(bkey, upgrade_prefix).filter(|&opt| opt > 0))
    });
    if is_scepter {
        upgraded.growth.has_scepter = true;
        if upgraded.growth.scepter_option.is_none() {
            upgraded.growth.scepter_option = option;
        }
    } else {
        upgraded.growth.has_shard = true;
        if upgraded.growth.shard_option.is_none() {
            upgraded.growth.shard_option = option;
        }
    }
    let mut out = ability_specials_from_core(key, &upgraded, &[], &[]);
    if let Some(data) = ability_data(key) {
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
        let charge_restore = item_charge_restore(def);
        let charges = if let Some((max_charges, _)) = charge_restore
            && max_charges > 0
        {
            max_charges
        } else if def.max_charges > 0 {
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
        if let Some((_, restore_ticks)) = charge_restore {
            push_unique_special(
                &mut out,
                "abilitychargerestoretime",
                alloc::vec![Arc::from(format_tenths(ticks_to_tenths(
                    restore_ticks,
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
    let (current_mana, current_cooldown_tenths) = ability_current_costs(
        def,
        bonus_ctx,
        q.level,
        q.current_mana,
        &mana,
        &cooldown_tenths,
    );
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
        has_scepter: bonus_ctx.growth.has_scepter,
        scepter_description,
        scepter_specials,
        has_shard: bonus_ctx.growth.has_shard,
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
        current_mana,
        current_cooldown_tenths,
        cost: None,
        available_main_shop: false,
        available_secret_shop: false,
        gold_deficit: None,
        stock: None,
        subtitle: None,
        specials,
        upgrades: Vec::new(),
    })
}

/// Whether the ability currently uses a replenishing charge pool (including talent-granted
/// charge pools whose restore period reuses the ability's normal cooldown).
fn ability_has_charges(def: &dotaoss_core::AbilityDef, bonus_ctx: &HeroBonusContext) -> bool {
    dotaoss_core::ability_charges::ability_charge_spec(def.id).is_some_and(|spec| {
        eval_ability_value_decs(spec.capacity.value, bonus_ctx)
            .iter()
            .any(|d| d.0 > 0)
    })
}

/// Active charge-restore intervals in milliseconds for charge-based abilities that define a
/// separate restore value (empty when the ability has no charge pool or reuses its normal
/// cooldown as the restore period).
fn ability_charge_restore_ms(
    def: &dotaoss_core::AbilityDef,
    bonus_ctx: &HeroBonusContext,
) -> Vec<u32> {
    if !ability_has_charges(def, bonus_ctx) {
        return Vec::new();
    }
    dotaoss_core::ability_charges::ability_charge_spec(def.id)
        .and_then(|spec| spec.restore)
        .map(|restore| {
            let ms: Vec<u32> = eval_ability_value_decs(restore.value, bonus_ctx)
                .into_iter()
                .map(|d| d.0.max(0) as u32)
                .collect();
            if ms.iter().any(|&v| v > 0) {
                ms
            } else {
                Vec::new()
            }
        })
        .unwrap_or_default()
}

/// Current learned-level mana and cooldown (in tenths of a second) displayed in the top-right
/// `#CurrentAbilityCosts` header. Returns `(None, None)` for unlearned abilities, prefers the
/// authoritative `current_mana` when disclosed (omitting zero), and omits cooldown when zero or
/// when the ability currently uses replenishing charges.
fn ability_current_costs(
    def: &dotaoss_core::AbilityDef,
    bonus_ctx: &HeroBonusContext,
    level: Option<u16>,
    current_mana: Option<i32>,
    mana: &[u16],
    cooldown_tenths: &[u32],
) -> (Option<u16>, Option<u32>) {
    let Some(idx) = level.and_then(|n| usize::from(n).checked_sub(1)) else {
        return (None, None);
    };
    let top_mana = match current_mana {
        Some(cost) => (cost > 0).then(|| cost.min(i32::from(u16::MAX)) as u16),
        None => mana.get(idx).or_else(|| mana.last()).copied(),
    }
    .filter(|&m| m > 0);
    let top_cd = (!ability_has_charges(def, bonus_ctx))
        .then(|| {
            cooldown_tenths
                .get(idx)
                .or_else(|| cooldown_tenths.last())
                .copied()
        })
        .flatten()
        .filter(|&c| c > 0);
    (top_mana, top_cd)
}

/// The mana that an ability costs at each level, and the tenths of a second it rests after a cast
/// (or restores a charge for charge-based abilities), scaled by the inspected unit's cast rates.
pub(super) fn ability_costs(
    def: &dotaoss_core::AbilityDef,
    bonus_ctx: &HeroBonusContext,
    rate: TickRate,
) -> (Vec<u16>, Vec<u32>) {
    let core_data = ability_data(def.key);
    let mana_rate_bp = bonus_ctx.mana_rate_bp();
    let raw_mana: Vec<u16> = if let Some(val) = core_data.and_then(|d| {
        d.values
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case("abilitymanacost"))
    }) {
        eval_ability_value_decs(val, bonus_ctx)
            .into_iter()
            .map(|d| scaled_mana(d.trunc(), mana_rate_bp))
            .map(|v| v.clamp(0, i32::from(u16::MAX)) as u16)
            .collect()
    } else {
        def.mana
            .iter()
            .copied()
            .map(|v| scaled_mana(v, mana_rate_bp))
            .map(|v| v.clamp(0, i32::from(u16::MAX)) as u16)
            .collect()
    };
    let mut mana = if raw_mana.iter().any(|&v| v > 0) {
        raw_mana
    } else {
        Vec::new()
    };
    if mana.len() > 1 && mana.iter().all(|&v| v == mana[0]) {
        mana.truncate(1);
    }
    let cd_rate_bp = bonus_ctx.cooldown_rate_bp();
    let charge_restore_ms = ability_charge_restore_ms(def, bonus_ctx);
    let base_cooldown_ms: Vec<u32> = if !charge_restore_ms.is_empty() {
        charge_restore_ms
    } else if let Some(val) = core_data.and_then(|d| {
        d.values
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case("abilitycooldown"))
    }) {
        eval_ability_value_decs(val, bonus_ctx)
            .into_iter()
            .map(|d| d.0.max(0) as u32)
            .collect()
    } else if !def.cooldown_ms.is_empty() {
        def.cooldown_ms.iter().map(|ms| ms.0).collect()
    } else {
        def.cooldown
            .iter()
            .copied()
            .map(|t| ticks_to_ms(t, rate))
            .collect()
    };
    let mut cooldown_tenths: Vec<u32> = if base_cooldown_ms.iter().any(|&ms| ms > 0) {
        base_cooldown_ms
            .into_iter()
            .map(|ms| scaled_ms_to_tenths(ms, cd_rate_bp))
            .collect()
    } else {
        Vec::new()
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
        .cast_rates()
        .map_or(rules::NOMINAL_BP, |(cooldown, _)| cooldown);
    Some(dotaoss_core::cooldown_after(ticks.count(), pace))
}

/// What a hero has in the slot of the neutral item, with its enchantment.
fn neutral_item(
    ui: &Ui,
    held: &NeutralEquipmentView,
    cast_rates: Option<(i32, i32)>,
    rate: TickRate,
    art: &TooltipArt<'_>,
) -> Option<hud::NeutralItem> {
    let tier = super::neutrals::tier_of(held)?;
    let artifact = held.artifact?;
    let first = dotaoss_core::neutral_artifact_tier(artifact)?;
    let told = |id, level, mana, rates| {
        let mut item = item_details(ui, ItemQuery::held(id, mana, rates), rate, art)?;
        super::neutrals::at_level(&mut item, level);
        Some(item)
    };
    let enchantment = held.enchantment.as_ref();
    let enchantment = enchantment.and_then(|it| told(it.item, it.level, None, None));
    Some(hud::NeutralItem {
        part: match enchantment {
            Some(_) => hud::NeutralPart::Whole,
            None => hud::NeutralPart::Artifact,
        },
        tier,
        item: told(artifact, tier - first + 1, held.mana_cost(), cast_rates)?,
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
    let mut item = item_details(ui, ItemQuery::held(item, None, None), rate, art)?;
    super::neutrals::at_level(&mut item, level.unwrap_or(1));
    Some(hud::NeutralItem {
        part: shelf.part,
        tier: shelf.tier,
        item,
        enchantment: None,
    })
}

/// Has the tooltip of an item tell which rune it keeps in place of its price, and for how long until
/// it is used by itself. The game leaves out the time.
fn tell_rune(ui: &Ui, details: &mut hud::Details, item: &ItemView, rate: TickRate) {
    let name = match item.rune {
        Some(RuneKind::AmplifyDamage) => "double_damage",
        Some(RuneKind::Haste) => "haste",
        Some(RuneKind::Illusion) => "illusion",
        Some(RuneKind::Invisibility) => "invisible",
        Some(RuneKind::Regeneration) => "regeneration",
        Some(RuneKind::Arcane) => "arcane",
        Some(RuneKind::Water) => "water",
        Some(RuneKind::Bounty) => "bounty",
        Some(RuneKind::Shield) => "shield",
        None => return,
    };
    let name = opt_token(ui, &format!("DOTA_Tooltip_Ability_item_bottle_{name}"));
    let Some(name) = name.and_then(|name| ui.locale().get(&name)) else {
        return;
    };
    let left = item.rune_left().map(|left| {
        let seconds = ticks_to_secs(left.count(), rate);
        format!(" ( {}:{:02} )", seconds / 60, seconds % 60)
    });
    details.subtitle = PlayerText::new(&format!("{name}{}", left.unwrap_or_default())).ok();
    details.cost = None;
}

/// What the shop of a player has left of an item that it does not always have.
fn stock_left(
    frame: &WorldFrame<'_>,
    player: Option<&PlayerView>,
    item: ItemId,
) -> Option<hud::StockLeft> {
    let team = player?.team;
    let mut rows = frame.shop_view().stock.iter();
    let row = rows.find(|row| row.team == team && row.item == item)?;
    Some(hud::StockLeft {
        amount: u16::from(row.left),
        restock_seconds: i32::from(ticks_to_secs(row.restock_left.count(), frame.rate())),
    })
}

struct ItemQuery {
    id: ItemId,
    level: Option<u16>,
    current_mana: Option<i32>,
    aim: Option<Aim>,
    player_gold: Option<i32>,
    from_shop: bool,
    cast_rates: Option<(i32, i32)>,
}

impl ItemQuery {
    /// An item that nobody would buy.
    fn held(id: ItemId, current_mana: Option<i32>, cast_rates: Option<(i32, i32)>) -> Self {
        Self {
            id,
            level: None,
            current_mana,
            aim: None,
            player_gold: None,
            from_shop: false,
            cast_rates,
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

/// Maximum charge count and restore period for items that passively regain charges over time.
/// Covers generic charge-pool items (`charge_restore_ticks`) as well as items whose recharge clock
/// lives in their specialized effect or barrier descriptor.
pub(super) fn item_charge_restore(def: &dotaoss_core::ItemDef) -> Option<(u8, u32)> {
    if def.charge_restore_ticks > 0 && def.max_charges > 0 {
        Some((def.max_charges, def.charge_restore_ticks))
    } else if let dotaoss_core::UseSpec::HolyLocket(spec) = def.effect
        && spec.recharge_ticks > 0
    {
        Some((def.cast_charges, spec.recharge_ticks))
    } else if let Some(barrier) = def.charge_barrier
        && barrier.recharge_ticks > 0
    {
        Some((barrier.max_charges, barrier.recharge_ticks))
    } else {
        None
    }
}

/// Whether an item displays a header cooldown in `CurrentItemCosts`.
/// Charge-restoring items and toggle items whose cooldown comes solely from `toggle_cooldown`
/// carry no `AbilityCooldown` in Dota 7029 and omit the header cooldown, while toggle items with
/// a real `AbilityCooldown` keep it.
fn item_has_header_cooldown(def: &dotaoss_core::ItemDef) -> bool {
    def.cooldown > 0
        && item_charge_restore(def).is_none()
        && !(def.behavior.has(Behavior::TOGGLE)
            && def.values.iter().any(|&(k, _)| k == "toggle_cooldown"))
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
    let mana_rate_bp = q.cast_rates.map_or(rules::NOMINAL_BP, |(_, mana)| mana);
    let cost_mana = q
        .current_mana
        .unwrap_or_else(|| scaled_mana(def.mana_cost, mana_rate_bp));
    if cost_mana > 0 {
        mana.push(cost_mana.min(i32::from(u16::MAX)) as u16);
    }
    let mut cooldown_tenths = Vec::new();
    if item_has_header_cooldown(def) {
        let cd_rate_bp = q.cast_rates.map_or(rules::NOMINAL_BP, |(cd, _)| cd);
        cooldown_tenths.push(scaled_ms_to_tenths(
            ticks_to_ms(def.cooldown, rate),
            cd_rate_bp,
        ));
    }
    let base_mana: Vec<u16> = (def.mana_cost > 0)
        .then_some(def.mana_cost.min(i32::from(u16::MAX)) as u16)
        .into_iter()
        .collect();
    let base_cooldown_tenths: Vec<u32> = (def.cooldown > 0)
        .then_some(ticks_to_tenths(def.cooldown, rate))
        .into_iter()
        .collect();
    let specials = item_specials_from_core(q.id, rate, &base_mana, &base_cooldown_tenths);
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
        current_mana: None,
        current_cooldown_tenths: None,
        cost,
        available_main_shop: q.from_shop && cost.is_some() && !def.secret_shop,
        available_secret_shop: q.from_shop && cost.is_some() && def.secret_shop,
        gold_deficit,
        stock: None,
        subtitle: None,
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
    // An effect that says nobody laid it is the wearer's own.
    let holder = effect.caster.map_or(Some(q.unit), |_| caster);
    let held = HeroBonusContext::from_views(q.frame, None, holder);
    let words = effect_words(ui.locale(), def, effect, q.unit, caster, &held, rate)?;
    // As in the game the text tells the whole time, and the ring of the icon what is left of it.
    let duration_tenths = effect.time.map(|t| ticks_to_tenths(t.total.count(), rate));
    Some(hud::Tooltip {
        target: target(ui, q.panel)?,
        side: edge(ui, q.panel, q.panel, hud::Edge::Right),
        body: hud::TooltipBody::Buff {
            name: words.name,
            description: words.description,
            duration_tenths,
            level: words.level,
            is_undispellable: words.is_undispellable,
            specials: words.specials,
        },
    })
}

/// What the tooltip of an effect says, and the numbers that stand in it.
struct EffectWords {
    name: LocKey,
    /// Absent for an effect whose text has a number that nothing here knows.
    description: Option<LocKey>,
    /// Of the ability that laid a buff. The level of an item is not told, nor that of a debuff.
    level: Option<u16>,
    is_undispellable: bool,
    specials: Vec<SpecialValue>,
}

/// The words of `effect` on `wearer`, by whom `caster` is, and what the hero that laid it holds.
fn effect_words(
    locale: &Locale,
    def: &EffectDef,
    effect: &EffectView,
    wearer: &UnitView,
    caster: Option<&UnitView>,
    held: &HeroBonusContext,
    rate: TickRate,
) -> Option<EffectWords> {
    let token = |key: &str| locale.token(key).ok();
    let words = names_of_effect(def.key).find_map(|name| {
        let base = format!("DOTA_Tooltip_{name}");
        Some((token(&base)?, token(&format!("{base}_Description"))))
    });
    // An effect without words of its own is called after what laid it, and nothing more is told.
    let laid_by = || {
        let key = match effect.inflictor? {
            Inflictor::Ability(ability) => dotaoss_core::ability_def(ability)?.key,
            Inflictor::Item(item) => dotaoss_core::item_def(item)?.key,
            _ => return None,
        };
        Some((token(&format!("DOTA_Tooltip_ability_{key}"))?, None))
    };
    let (name, description) = words.or_else(laid_by)?;
    let (inflictor_key, level) = resolve_effect_inflictor(def.key, effect, wearer, caster);
    let laid = LaidEffect {
        effect,
        wearer,
        caster,
        def,
        held,
        laid_by: inflictor_key,
        level,
        max_level: inflictor_key.map_or(1, max_level),
    };
    let mut specials = Vec::new();
    // What an item gives to its bearer is told of with a plus, and is not what its effect does.
    let mut given = Vec::new();
    if let Some(key) = inflictor_key {
        let is_given = |special: &SpecialValue| {
            let label = format!("DOTA_Tooltip_ability_{key}_{}", special.name);
            let label = token(&label).and_then(|label| locale.get(&label));
            label.is_some_and(|label| label.starts_with('+'))
        };
        (given, specials) = match dotaoss_core::item_by_key(key) {
            Some(item) => {
                let all = item_specials_from_core(item, rate, &[], &[]);
                all.into_iter().partition(is_given)
            }
            None => (given, ability_specials_from_core(key, held, &[], &[])),
        };
    }
    let is_told = |description: &LocKey| {
        let text = locale.get(description);
        text.is_some_and(|text| synthesize_modifier_properties(text, &laid, &mut specials))
    };
    let description = description.filter(is_told);
    specials.extend(given);
    let laid_by_ability = inflictor_key.and_then(ability_data);
    Some(EffectWords {
        name,
        description,
        level: level.filter(|_| laid_by_ability.is_some() && !def.harmful),
        is_undispellable: laid_by_ability.is_some_and(|data| data.dispel == Dispel::No),
        specials,
    })
}

/// What the texts of the game can call an effect: by its own name, without the word that says that an
/// item lays it, or without the last word, which tells the parts of one effect from each other.
fn names_of_effect(key: &str) -> impl Iterator<Item = String> {
    let of_item = key.split_once("_item_");
    let of_item = of_item.map(|(kind, name)| format!("{kind}_{name}"));
    let whole = key.rsplit_once('_').map(|(whole, _)| whole.to_string());
    [Some(key.to_string()), of_item, whole]
        .into_iter()
        .flatten()
}

/// What the tooltip of one effect says of it, with each number in its place.
#[cfg(any(test, feature = "snapshot"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectAuditEntry {
    pub effect: dotaoss_proto::EffectId,
    /// The words that the game has for it, whether all of its numbers are known or not.
    pub text: Option<LocKey>,
    /// Absent where the tooltip shows a name alone.
    pub description: Option<LocKey>,
    pub level: Option<u16>,
    /// The key of the ability or item that lays it.
    pub laid_by: Option<&'static str>,
    pub specials: Vec<SpecialValue>,
}

/// What the tooltip of every effect with words says on `wearer`, laid by another unit of the first level
/// with the first level of the ability that lays it: as each was filmed in the game.
#[cfg(any(test, feature = "snapshot"))]
pub fn all_effect_audit_entries(
    locale: &Locale,
    wearer: &UnitView,
    rate: TickRate,
) -> Vec<EffectAuditEntry> {
    let known = (0..=u16::MAX).map(dotaoss_proto::EffectId);
    let known = known.filter_map(|id| dotaoss_core::effect_def(id).filter(|def| def.id == id));
    let shown = known.filter(|def| !def.retired && !def.hidden);
    let mut caster = wearer.clone();
    caster.id = dotaoss_proto::EntityId::new(u16::MAX.into(), 0);
    let held = HeroBonusContext::of_growth(Growth {
        hero_level: caster.level,
        ..Growth::default()
    });
    let entry = |def: &EffectDef| {
        let effect = EffectView {
            key: 0,
            id: def.id,
            time: None,
            stacks: None,
            caster: Some(caster.id),
            inflictor: None,
            effective_controls: 0,
        };
        let (laid_by, _) = resolve_effect_inflictor(def.key, &effect, wearer, None);
        let mut caster = caster.clone();
        let ability = laid_by.and_then(AbilityId::from_key);
        caster.abilities.truncate(usize::from(ability.is_some()));
        for (held, id) in caster.abilities.iter_mut().zip(ability) {
            held.id = id;
            held.level = Some(1);
        }
        let caster = Some(&caster);
        let words = effect_words(locale, def, &effect, wearer, caster, &held, rate)?;
        let mut texts = names_of_effect(def.key);
        let text = texts.find_map(|name| {
            let named = locale.token(&format!("DOTA_Tooltip_{name}")).is_ok();
            let text = locale.token(&format!("DOTA_Tooltip_{name}_Description"));
            named.then_some(text.ok())
        });
        Some(EffectAuditEntry {
            effect: def.id,
            text: text.flatten(),
            description: words.description,
            level: words.level,
            laid_by,
            specials: words.specials,
        })
    };
    shown.filter_map(entry).collect()
}

fn ability_level_on(unit: &UnitView, ab: AbilityId) -> Option<u16> {
    unit.abilities
        .iter()
        .find(|a| a.id == ab)
        .and_then(|a| a.level)
        .map(u16::from)
        .filter(|&l| l > 0)
}

/// The most levels that an ability has. An item lays what it lays at its first.
fn max_level(key: &str) -> u16 {
    ability_data(key).map_or(1, |data| u16::from(data.max_level))
}

/// What laid an effect, and the level of that ability where it is seen: an ability of one level needs
/// no seeing.
fn resolve_effect_inflictor(
    effect_key: &str,
    effect: &EffectView,
    unit: &UnitView,
    caster: Option<&UnitView>,
) -> (Option<&'static str>, Option<u16>) {
    let find_ab_level = |ab: AbilityId, key: &str| {
        let seen = caster.and_then(|caster| ability_level_on(caster, ab));
        let by_itself = || ability_level_on(unit, ab).filter(|_| caster.is_none());
        let only = (max_level(key) == 1).then_some(1);
        seen.or_else(by_itself).or(only)
    };
    match effect.inflictor {
        Some(Inflictor::Ability(ab)) => {
            let key = dotaoss_core::ability_def(ab).map(|def| def.key);
            return (key, key.and_then(|key| find_ab_level(ab, key)));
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
            return (Some(adef.key), find_ab_level(ab, adef.key));
        }
        if let Some(it) = dotaoss_core::item_by_key(candidate)
            .or_else(|| dotaoss_core::item_by_key(&format!("item_{candidate}")))
            && let Some(idef) = dotaoss_core::item_def(it)
        {
            return (Some(idef.key), Some(1));
        }
        if let Some(data) = ability_data(candidate) {
            return (Some(data.key), (data.max_level == 1).then_some(1));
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

fn build_effect_laying<'a>(
    unit: &UnitView,
    caster: Option<&UnitView>,
    effect: &EffectView,
    level: Option<u16>,
    values: &'a dyn Fn(&Lv, usize) -> Dec,
) -> Laying<'a> {
    let rank = level
        .and_then(|l| usize::from(l).checked_sub(1))
        .unwrap_or(0);
    let stacks = effect.stacks.unwrap_or(1).clamp(1, u32::from(u16::MAX)) as u16;
    // A caster that the match leaves out is out of sight, so it is not the wearer.
    let on_caster = effect.caster == Some(unit.id);
    let wearer_str_tenths = ((i64::from(unit.attributes.strength.raw) * 10) >> 16) as i32;
    let wearer_health = if unit.max_hp > 0 {
        Fixed::from_raw(((i64::from(unit.hp.max(0)) << 16) / i64::from(unit.max_hp)) as i32)
    } else {
        Fixed::ONE
    };
    let mut laying = Laying::new(rank, values)
        .with_stacks(stacks)
        .with_on_caster(on_caster)
        .with_wearer_mana(Fixed::from_int(unit.mana), Fixed::from_int(unit.max_mana))
        .with_wearer_strength(wearer_str_tenths)
        .with_wearer_health(wearer_health)
        .with_wearer_attributes(unit.attributes, unit.primary)
        .with_wearer_armor(unit.armor);
    if let Some(c) = caster {
        let agility = agility_without(effect.id, c, &laying);
        laying = laying
            .with_caster_agility(agility.to_int())
            .with_caster_level(i32::from(c.level));
    }
    if let Some(t) = effect.time
        && !t.total.is_zero()
    {
        laying = laying.with_age(t.total.saturating_sub(t.left).count(), t.total.count());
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

/// The agility of a caster without the share of it that the effect gives it: what the rules take for
/// the whole.
fn agility_without(effect: EffectId, caster: &UnitView, laying: &Laying<'_>) -> Fixed {
    let agility = caster.attributes.agility;
    let wears = caster.effects.iter().any(|worn| worn.id == effect);
    match own_agility_share(effect) {
        Some(share) if wears && agility > Fixed::ZERO => {
            let most = agility + share(laying, agility);
            // The last bit of the share was cut off, and a whole number must not fall below itself.
            agility.mul_ratio(agility.raw, most.raw) + Fixed::from_raw(2)
        }
        _ => agility,
    }
}

pub(super) fn effect_stat_hundredths(prop: &str, s: &EffectStat) -> Option<i64> {
    let d = &s.delta;
    let fx100 = |f: Fixed| (i64::from(f.raw) * 100) >> 16;
    let val = match prop {
        "MOVESPEED_BONUS_PERCENTAGE" => i64::from(d.move_speed_bp) + fx100(s.pace),
        "MOVESPEED_BONUS_CONSTANT" => i64::from(d.move_speed) * 100,
        "ATTACKSPEED_BONUS_CONSTANT" => i64::from(d.attack_speed) * 100 + fx100(s.attack_speed),
        "PHYSICAL_ARMOR_BONUS" => i64::from(d.armor_tenths) * 10,
        "PHYSICAL_ARMOR_TOTAL_PERCENTAGE" => i64::from(d.total_armor_pct) * 100,
        "PREATTACK_BONUS_DAMAGE" => i64::from(d.damage) * 100,
        "BASEDAMAGEOUTGOING_PERCENTAGE" => i64::from(d.damage_bp),
        "DAMAGEOUTGOING_PERCENTAGE" | "TOTALDAMAGEOUTGOING_PERCENTAGE" => {
            i64::from(d.outgoing_damage_pct) * 100
        }
        "INCOMING_DAMAGE_PERCENTAGE" => i64::from(d.incoming_damage_bp),
        "HEALTH_REGEN_CONSTANT" => i64::from(d.hp_regen_hundredths) + fx100(s.hp_regen),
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
    Some(val)
}

/// Puts the number of every property that `raw_desc` names into `specials`, and says whether all of
/// them are known. A text that names one property for several numbers is not told: which of them is
/// which, nothing says.
fn synthesize_modifier_properties(
    raw_desc: &str,
    effect: &LaidEffect<'_>,
    specials: &mut Vec<SpecialValue>,
) -> bool {
    let mut told: Vec<SpecialValue> = Vec::new();
    for (around, print, property) in properties(raw_desc) {
        let is_same = |special: &SpecialValue| special.name.eq_ignore_ascii_case(property);
        if told.iter().any(is_same) {
            return false;
        }
        let change = property[PROPERTY.len()..].to_ascii_uppercase();
        let is_whole = !print.ends_with(['f', 'F']);
        let Some(number) = effect.number(raw_desc, &change, around, is_whole, specials) else {
            return false;
        };
        told.push(SpecialValue {
            name: Arc::from(property.to_ascii_lowercase()),
            levels: alloc::vec![Arc::from(number)],
        });
    }
    specials.extend(told);
    true
}

/// An effect as it is worn, for the numbers of its text.
struct LaidEffect<'a> {
    effect: &'a EffectView,
    wearer: &'a UnitView,
    caster: Option<&'a UnitView>,
    def: &'a EffectDef,
    /// What the hero that laid it has learned and holds.
    held: &'a HeroBonusContext,
    /// The key of the ability or item that laid it.
    laid_by: Option<&'static str>,
    /// Of the ability that laid it, counted from one, where it is seen.
    level: Option<u16>,
    /// The most that the level can be.
    max_level: u16,
}

impl LaidEffect<'_> {
    /// The number of one property, by the rules where they know it, or else by the script.
    fn number(
        &self,
        text: &str,
        change: &str,
        around: (&str, &str),
        is_whole: bool,
        script: &[SpecialValue],
    ) -> Option<String> {
        let ask = Ask {
            change,
            around,
            effect: self.def.key,
            harmful: self.def.harmful,
            is_whole,
            is_counted: self.effect.stacks.is_some(),
            level: self.level,
        };
        let by_script = || ask.of_script(script);
        let stacks = self.effect.stacks.map_or(1, i64::from);
        match self.by_rules(change, text)? {
            Told::Hundredths(of_stacks) if ask.is_of_stacks_alone(of_stacks, stacks, script) => {
                None
            }
            Told::Hundredths(hundredths) => Some(format_hundredths(hundredths)),
            Told::Nought => Some("0".into()),
            // Where the two do not agree, neither is told.
            Told::Never => by_script().filter(|number| number == "0"),
            Told::Unknown => by_script(),
        }
    }

    /// How it is laid, in the form that it is worn in. Absent where that form is not known.
    fn laying<'v>(
        &self,
        level: Option<u16>,
        values: &'v dyn Fn(&Lv, usize) -> Dec,
    ) -> Option<Laying<'v>> {
        let Self { effect, wearer, .. } = self;
        let laying = build_effect_laying(wearer, self.caster, effect, level, values);
        let is_near = |radius: &str| {
            let ability = Inflictor::Ability(AbilityId::from_key(self.laid_by?)?);
            let level = level.and_then(|level| u8::try_from(level).ok());
            let radius = self.held.growth.width(ability, radius, level)?;
            Some(wearer.pos.within(self.caster?.pos, radius))
        };
        // A caster that the match leaves out is out of sight, so it is not the wearer.
        let is_own = effect.caster == Some(wearer.id);
        let form = super::forms::worn(self.def.key, is_own, is_near)?;
        Some(laying.with_form(form))
    }

    /// Absent where the number hangs on the level or the form, and that is not seen.
    fn by_rules(&self, change: &str, text: &str) -> Option<Told> {
        let at = |level| {
            let values = |value: &Lv, rank| self.held.value(value.value, rank);
            let laying = self.laying(level, &values)?;
            Some(Worth::of(self.effect, self.wearer, &laying, level).told(change, text))
        };
        if self.level.is_some() {
            return at(self.level);
        }
        let first = at(Some(1))?;
        let is_one = (2..=self.max_level).all(|level| at(Some(level)) == Some(first));
        is_one.then_some(first)
    }
}

const PROPERTY: &str = "MODIFIER_PROPERTY_";

/// Every property that a text names between percent signs: the text on both sides, how the number is
/// printed, and the name.
fn properties(text: &str) -> impl Iterator<Item = ((&str, &str), &str, &str)> {
    let mut from = 0;
    core::iter::from_fn(move || {
        while let Some(at) = text[from..].find('%') {
            let at = from + at;
            let name = &text[at + 1..];
            let Some(end) = name.find('%') else {
                break;
            };
            let name = &name[..end];
            // A percent sign that stands for itself opens no name.
            let is_name = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
            let is_name = name.bytes().all(is_name);
            from = if is_name { at + end + 2 } else { at + 1 };
            let upper = name.to_ascii_uppercase();
            if let Some(start) = upper.find(PROPERTY)
                && matches!(&upper[..start], "" | "D" | "F" | "-D" | "-F")
                && name.len() > start + PROPERTY.len()
                && is_name
            {
                let (print, name) = name.split_at(start);
                return Some(((&text[..at], &text[from..]), print, name));
            }
        }
        None
    })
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
            .or_else(|| p.kit().map(|k| k.abilities.as_slice()))?;
        let ult = super::ultimate(abilities)?;
        if ult.level.unwrap_or(0) > 0 {
            let bonus_ctx = HeroBonusContext::from_views(frame, Some(p), hero_unit);
            let details = ability_details(
                ui,
                AbilityQuery {
                    id: ult.id,
                    level: ult.level.map(u16::from),
                    current_mana: ult.mana_cost(),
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
    use dotaoss_core::effect_stat;
    use dotaoss_proto::Talents;
    use dotaoss_proto::{
        AbilityView, ActivityView, Angle, Attributes, EntityId, GameSpan, SlotId, StatusFlags,
        Team, UnitKind, Vec2,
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
            attack_speed: Fixed::from_int(100),
            armor: Fixed::from_int(7),
            magic_resist: Fixed::ZERO,
            collision: Fixed::ZERO,
            bound: Fixed::ZERO,
            statuses: StatusFlags::default(),
            attributes: Attributes::all(20),
            primary: Some(Attribute::Strength),
            hero: None,
            owner: Some(SlotId::of::<0>()),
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
        }
    }

    fn effect_view(
        id: EffectId,
        caster: Option<EntityId>,
        inflictor: Option<Inflictor>,
    ) -> EffectView {
        EffectView {
            key: 0,
            id,
            time: None,
            stacks: None,
            caster,
            inflictor,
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
                let held = HeroBonusContext::of_growth(Growth {
                    hero_level: 1,
                    ..Growth::default()
                });
                let values = |value: &Lv, rank| held.value(value.value, rank);
                let laid = LaidEffect {
                    effect: &ev,
                    wearer: &unit,
                    caster: None,
                    def,
                    held: &held,
                    laid_by: None,
                    level: Some(lvl),
                    max_level: 4,
                };
                let laying = laid.laying(Some(lvl), &values);
                let Some(stat) = laying.and_then(|laying| effect_stat(id, &laying)) else {
                    continue;
                };
                for prop in props {
                    let expected_h = effect_stat_hundredths(prop, &stat).unwrap_or(0);
                    if expected_h == 0 {
                        continue;
                    }
                    let token_name = format!("MODIFIER_PROPERTY_{prop}");
                    let raw_desc = format!("Value: %d{token_name}%");
                    let mut specials = Vec::new();
                    synthesize_modifier_properties(&raw_desc, &laid, &mut specials);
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
                    aim: Aim::Unit,
                    passive: false,
                    on: false,
                    own: Some(dotaoss_proto::OwnAbilityView {
                        mana_cost: 0,
                        range: Some(800),
                        learnable: false,
                        enabled: true,
                        ..dotaoss_proto::OwnAbilityView::default()
                    }),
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

    /// The match leaves out a caster that is not in the view, and whoever wears the effect is in it.
    #[test]
    fn an_effect_of_an_unseen_caster_is_told_as_one_that_another_unit_laid() {
        let wearer = test_unit(1, Vec::new());
        let another = EntityId::new(2, 0);
        let held = HeroBonusContext::of_growth(Growth {
            hero_level: 10,
            ..Growth::default()
        });
        let values = |value: &Lv, rank| held.value(value.value, rank);
        let told = |def: &EffectDef, caster: Option<EntityId>| {
            let laid = LaidEffect {
                effect: &effect_view(def.id, caster, None),
                wearer: &wearer,
                caster: None,
                def,
                held: &held,
                laid_by: None,
                level: Some(4),
                max_level: 4,
            };
            let laying = laid.laying(laid.level, &values).expect(def.key);
            let text = "%dMODIFIER_PROPERTY_PREATTACK_BONUS_DAMAGE%";
            let mut numbers = Vec::new();
            synthesize_modifier_properties(text, &laid, &mut numbers);
            (laying.form::<super::super::forms::Form>(), numbers)
        };
        let form_if =
            |def: &EffectDef, is_own| super::super::forms::worn(def.key, is_own, |_| None);
        let effects = (0..4000).filter_map(|id| dotaoss_core::effect_def(EffectId(id)));
        let mut other_numbers = 0;
        for def in effects.filter(|def| form_if(def, true) != form_if(def, false)) {
            let by_another = told(def, Some(another));
            assert_eq!(told(def, None), by_another, "{}", def.key);
            let by_itself = told(def, Some(wearer.id));
            assert_ne!(by_itself.0, by_another.0, "{}", def.key);
            other_numbers += usize::from(by_itself.1 != by_another.1);
        }
        assert!(other_numbers > 0, "no damage hangs on who laid the effect");
    }

    /// Every number that hangs on whether the wearer laid the effect itself.
    #[test]
    fn a_number_of_an_unseen_caster_is_that_of_another_unit() {
        let wearer = test_unit(1, Vec::new());
        let held = HeroBonusContext::of_growth(Growth {
            hero_level: 10,
            ..Growth::default()
        });
        let values = |value: &Lv, rank| held.value(value.value, rank);
        let stat = |def: &EffectDef, caster: Option<EntityId>| {
            let effect = effect_view(def.id, caster, None);
            let laying = build_effect_laying(&wearer, None, &effect, Some(4), &values);
            format!("{:?}", dotaoss_core::effect_stat(def.id, &laying))
        };
        let mut wrong = Vec::new();
        let mut hang_on_it = Vec::new();
        for def in (0..4000).filter_map(|id| dotaoss_core::effect_def(EffectId(id))) {
            let by_another = stat(def, Some(EntityId::new(2, 0)));
            if stat(def, Some(wearer.id)) != by_another {
                hang_on_it.push(def.key);
            }
            if stat(def, None) != by_another {
                wrong.push(def.key);
            }
        }
        assert!(hang_on_it.len() >= 4, "{hang_on_it:?}");
        assert!(
            wrong.is_empty(),
            "told as its own: {wrong:?} of {hang_on_it:?}"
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
            let boosted_ctx = HeroBonusContext::of_growth(Growth {
                hero: Some(hdef.id),
                hero_level: 18,
                learned_talents: Talents { bits: u8::MAX },
                has_scepter: true,
                has_shard: true,
                ..Growth::default()
            });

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
                                    if k == dotaoss_core::HERO_LEVELUP {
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
                            let lvl_ctx = HeroBonusContext::of_growth(Growth {
                                hero_level: test_hero_level,
                                ..boosted_ctx.growth
                            });
                            for lvl in 0..actual_decs.len() {
                                let got = eval_ability_value_at(val, lvl, &lvl_ctx);
                                let expected =
                                    lv.held_at_hero_level(lvl, test_hero_level, |grantor| {
                                        match grantor {
                                            dotaoss_core::BonusRef::Talent { key, .. } => {
                                                lvl_ctx.holds_bonus(key)
                                            }
                                            dotaoss_core::BonusRef::Scepter => {
                                                lvl_ctx.growth.has_scepter
                                            }
                                            dotaoss_core::BonusRef::Shard => {
                                                lvl_ctx.growth.has_shard
                                            }
                                            dotaoss_core::BonusRef::ScepterChoice(opt) => {
                                                lvl_ctx.growth.has_scepter
                                                    && lvl_ctx.growth.scepter_option
                                                        == Some(opt.get())
                                            }
                                            dotaoss_core::BonusRef::ShardChoice(opt) => {
                                                lvl_ctx.growth.has_shard
                                                    && lvl_ctx.growth.shard_option
                                                        == Some(opt.get())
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

    #[test]
    fn cooldown_and_mana_reduction_scale_ability_and_charge_tooltips_with_tenths() {
        use alloc::vec;
        let rate = TickRate::DOTA;
        let fmt =
            |tenths: &[u32]| -> Vec<String> { tenths.iter().copied().map(format_tenths).collect() };

        // 1. Multi-level cooldowns scale every level with half-up tenths and strip trailing `.0`.
        // Verified on build 7029: Octarine (20% -> 8000 bp), Octarine+Arcane (6000 bp),
        // Octarine+Arcane+Feverish (5100 bp) on Berserker's Call, Battle Hunger, Culling Blade,
        // and sub-second Counter Helix (0.3s).
        let ability = |key: &str| {
            dotaoss_core::ABILITIES
                .iter()
                .find(|def| def.key == key)
                .expect(key)
        };
        let call = ability("axe_berserkers_call");
        let hunger = ability("axe_battle_hunger");
        let cull = ability("axe_culling_blade");
        let helix = ability("axe_counter_helix");

        let ctx_at = |cd_bp: i32, mana_bp: i32| HeroBonusContext {
            growth: Growth {
                hero: Some(HeroId::AXE),
                hero_level: 18,
                ..Growth::default()
            },
            cast_rates: Some((cd_bp, mana_bp)),
        };

        let (mana_base, cd_base) =
            ability_costs(call, &HeroBonusContext::of_hero(HeroId::AXE), rate);
        assert_eq!(mana_base, vec![90, 100, 110, 120]);
        assert_eq!(fmt(&cd_base), vec!["18", "16", "14", "12"]);

        let (mana_oct, cd_oct) = ability_costs(call, &ctx_at(8_000, 10_000), rate);
        assert_eq!(mana_oct, vec![90, 100, 110, 120]);
        assert_eq!(fmt(&cd_oct), vec!["14.4", "12.8", "11.2", "9.6"]);

        let (mana_arc, cd_arc) = ability_costs(call, &ctx_at(6_000, 7_000), rate);
        assert_eq!(mana_arc, vec![63, 70, 77, 84]);
        assert_eq!(fmt(&cd_arc), vec!["10.8", "9.6", "8.4", "7.2"]);

        let (_, cd_fev_q) = ability_costs(call, &ctx_at(5_100, 7_000), rate);
        assert_eq!(fmt(&cd_fev_q), vec!["9.2", "8.2", "7.1", "6.1"]);

        let (_, cd_fev_w) = ability_costs(hunger, &ctx_at(5_100, 7_000), rate);
        assert_eq!(fmt(&cd_fev_w), vec!["10.2", "7.7", "5.1", "2.6"]);

        let (mana_fev_r, cd_fev_r) = ability_costs(cull, &ctx_at(5_100, 7_000), rate);
        assert_eq!(mana_fev_r, vec![70, 87, 105]);
        assert_eq!(fmt(&cd_fev_r), vec!["40.8", "38.3", "35.7"]);

        for cd_bp in [8_000, 6_000, 5_100] {
            let (_, cd_e) = ability_costs(helix, &ctx_at(cd_bp, 10_000), rate);
            assert_eq!(fmt(&cd_e), vec!["0.2"]);
        }

        // 2. Flat talent cooldown reduction applies BEFORE multiplicative CDR.
        let grave = ability("dazzle_shallow_grave");
        let dazzle_talents = hero_data(HeroId::DAZZLE).unwrap().talents;
        let talent_idx = dazzle_talents
            .iter()
            .position(|&k| k == "special_bonus_unique_dazzle_shallow_grave_cooldown")
            .unwrap() as u8;
        let learned = Talents {
            bits: 1u8 << talent_idx,
        };
        let dazzle_ctx = |with_talent: bool, cd_bp: i32, mana_bp: i32| HeroBonusContext {
            growth: Growth {
                hero: Some(HeroId::DAZZLE),
                hero_level: 25,
                learned_talents: if with_talent {
                    learned
                } else {
                    Talents::default()
                },
                ..Growth::default()
            },
            cast_rates: Some((cd_bp, mana_bp)),
        };
        assert_eq!(
            fmt(&ability_costs(grave, &dazzle_ctx(false, 10_000, 10_000), rate).1),
            vec!["30", "26", "22", "18"]
        );
        assert_eq!(
            fmt(&ability_costs(grave, &dazzle_ctx(false, 8_000, 10_000), rate).1),
            vec!["24", "20.8", "17.6", "14.4"]
        );
        assert_eq!(
            fmt(&ability_costs(grave, &dazzle_ctx(true, 10_000, 10_000), rate).1),
            vec!["27", "23", "19", "15"]
        );
        assert_eq!(
            fmt(&ability_costs(grave, &dazzle_ctx(true, 8_000, 10_000), rate).1),
            vec!["21.6", "18.4", "15.2", "12"]
        );
        let (grave_mana, grave_cd) = ability_costs(grave, &dazzle_ctx(true, 6_000, 7_000), rate);
        assert_eq!(grave_mana, vec![63, 70, 77, 84]);
        assert_eq!(fmt(&grave_cd), vec!["16.2", "13.8", "11.4", "9"]);

        // 3. Charge-based abilities show scaled charge restore time in the cooldown bar
        // while keeping base KV `AbilityChargeRestoreTime` specials unscaled.
        let shrapnel = ability("sniper_shrapnel");
        let (shrap_mana, shrap_cd) = ability_costs(
            shrapnel,
            &HeroBonusContext {
                growth: Growth::of_hero(HeroId::SNIPER),
                cast_rates: Some((6_000, 7_000)),
            },
            rate,
        );
        assert_eq!(shrap_mana, vec![52]);
        assert_eq!(fmt(&shrap_cd), vec!["21"]);
        let shrap_specials = ability_specials_from_core(
            shrapnel.key,
            &HeroBonusContext {
                growth: Growth::of_hero(HeroId::SNIPER),
                cast_rates: Some((6_000, 7_000)),
            },
            &shrap_mana,
            &shrap_cd,
        );
        let base_restore = shrap_specials
            .iter()
            .find(|s| s.name.as_ref() == "abilitychargerestoretime")
            .unwrap();
        assert_eq!(base_restore.levels.as_slice(), &[Arc::from("35")]);

        let astral = ability("void_spirit_astral_step");
        assert_eq!(
            fmt(&ability_costs(
                astral,
                &HeroBonusContext::of_hero(HeroId::VOID_SPIRIT),
                rate
            )
            .1),
            vec!["25", "20", "15"]
        );
        assert_eq!(
            fmt(&ability_costs(
                astral,
                &HeroBonusContext {
                    growth: Growth::of_hero(HeroId::VOID_SPIRIT),
                    cast_rates: Some((8_000, 10_000)),
                },
                rate,
            )
            .1),
            vec!["20", "16", "12"]
        );
        assert_eq!(
            fmt(&ability_costs(
                astral,
                &HeroBonusContext {
                    growth: Growth::of_hero(HeroId::VOID_SPIRIT),
                    cast_rates: Some((6_000, 7_000)),
                },
                rate,
            )
            .1),
            vec!["15", "12", "9"]
        );

        let purge = ability("shadow_demon_demonic_purge");
        assert_eq!(
            fmt(&ability_costs(
                purge,
                &HeroBonusContext {
                    growth: Growth {
                        hero: Some(HeroId::SHADOW_DEMON),
                        has_scepter: true,
                        ..Growth::default()
                    },
                    cast_rates: Some((8_000, 10_000)),
                },
                rate,
            )
            .1),
            vec!["56", "52", "48"]
        );
    }

    #[test]
    fn item_cooldown_scaling_rounds_half_up_to_tenths_and_strips_trailing_zero() {
        let rate = TickRate::DOTA;
        let scaled = |key: &str, cd_bp: i32| -> Option<String> {
            let id = dotaoss_core::item_by_key(key)?;
            let def = dotaoss_core::item_def(id)?;
            item_has_header_cooldown(def)
                .then(|| format_tenths(scaled_ms_to_tenths(ticks_to_ms(def.cooldown, rate), cd_bp)))
        };
        assert_eq!(scaled("item_blink", 10_000).as_deref(), Some("15"));
        assert_eq!(scaled("item_blink", 8_000).as_deref(), Some("12"));
        assert_eq!(scaled("item_blink", 7_500).as_deref(), Some("11.3"));
        assert_eq!(scaled("item_blink", 6_000).as_deref(), Some("9"));
        assert_eq!(scaled("item_black_king_bar", 8_000).as_deref(), Some("76"));
        assert_eq!(scaled("item_black_king_bar", 6_000).as_deref(), Some("57"));
        assert_eq!(scaled("item_force_staff", 8_000).as_deref(), Some("15.2"));
        assert_eq!(scaled("item_force_staff", 6_000).as_deref(), Some("11.4"));
        assert_eq!(scaled("item_refresher", 6_000).as_deref(), Some("108"));
        assert_eq!(scaled("item_tpscroll", 8_000).as_deref(), Some("64"));
        assert_eq!(scaled("item_tpscroll", 6_000).as_deref(), Some("48"));
        assert_eq!(
            scaled("item_psychic_headband", 5_100).as_deref(),
            Some("7.1")
        );
        // Toggle item with real AbilityCooldown (Divine Rapier) keeps its scaled header cooldown.
        assert_eq!(scaled("item_rapier", 10_000).as_deref(), Some("6"));
        assert_eq!(scaled("item_rapier", 8_000).as_deref(), Some("4.8"));
        // Charge-restoring items and toggle_cooldown-only items omit header cooldowns in build 7029.
        assert_eq!(scaled("item_holy_locket", 10_000), None);
        assert_eq!(scaled("item_holy_locket", 8_000), None);
        assert_eq!(scaled("item_hand_of_midas", 6_000), None);
        assert_eq!(scaled("item_consecrated_wraps", 6_000), None);
        assert_eq!(scaled("item_armlet", 10_000), None);
        assert_eq!(scaled("item_armlet", 8_000), None);
        assert_eq!(scaled("item_berserkers_sabatons", 10_000), None);
        assert_eq!(scaled("item_berserkers_sabatons", 8_000), None);
    }

    #[test]
    fn zero_at_max_level_and_talent_charge_abilities_preserve_bottom_zeros_and_hide_zero_or_charged_top_right_costs()
     {
        use alloc::vec;
        let rate = TickRate::DOTA;
        let fmt =
            |tenths: &[u32]| -> Vec<String> { tenths.iter().copied().map(format_tenths).collect() };
        let ability = |key: &str| {
            dotaoss_core::ABILITIES
                .iter()
                .find(|def| def.key == key)
                .expect(key)
        };

        // 1. Wraith King Reincarnation: mana 220 / 110 / 0, cooldown 180 / 150 / 120.
        // Live 7029 preserves trailing `0` in the bottom row and hides top-right mana at Lv3.
        let reinc = ability("skeleton_king_reincarnation");
        let wk_base = HeroBonusContext::of_hero(HeroId::WRAITH_KING);
        let (wk_mana, wk_cd) = ability_costs(reinc, &wk_base, rate);
        assert_eq!(wk_mana, vec![220, 110, 0]);
        assert_eq!(fmt(&wk_cd), vec!["180", "150", "120"]);
        assert_eq!(
            ability_current_costs(reinc, &wk_base, Some(2), Some(110), &wk_mana, &wk_cd),
            (Some(110), Some(1_500))
        );
        assert_eq!(
            ability_current_costs(reinc, &wk_base, Some(3), Some(0), &wk_mana, &wk_cd),
            (None, Some(1_200))
        );
        // Fallback when match `current_mana` is None also resolves Lv3 as 0 -> hidden.
        assert_eq!(
            ability_current_costs(reinc, &wk_base, Some(3), None, &wk_mana, &wk_cd),
            (None, Some(1_200))
        );
        let wk_oct = HeroBonusContext {
            growth: Growth::of_hero(HeroId::WRAITH_KING),
            cast_rates: Some((8_000, 10_000)),
        };
        let (wk_mana_oct, wk_cd_oct) = ability_costs(reinc, &wk_oct, rate);
        assert_eq!(wk_mana_oct, vec![220, 110, 0]);
        assert_eq!(fmt(&wk_cd_oct), vec!["144", "120", "96"]);
        assert_eq!(
            ability_current_costs(reinc, &wk_oct, Some(3), Some(0), &wk_mana_oct, &wk_cd_oct),
            (None, Some(960))
        );

        // 2. Weaver Time Lapse (mana 150 / 75 / 0) and Kez Shodo Sai (mana 30 / 20 / 10 / 0).
        let lapse = ability("weaver_time_lapse");
        let weaver_ctx = HeroBonusContext::of_hero(HeroId::WEAVER);
        let (lapse_mana, lapse_cd) = ability_costs(lapse, &weaver_ctx, rate);
        assert_eq!(lapse_mana, vec![150, 75, 0]);
        assert_eq!(
            ability_current_costs(lapse, &weaver_ctx, Some(3), Some(0), &lapse_mana, &lapse_cd),
            (None, Some(400))
        );
        assert_eq!(
            ability_current_costs(lapse, &weaver_ctx, Some(3), None, &lapse_mana, &lapse_cd),
            (None, Some(400))
        );

        let shodo = ability("kez_shodo_sai");
        let kez_ctx = HeroBonusContext::of_hero(HeroId::KEZ);
        let (shodo_mana, shodo_cd) = ability_costs(shodo, &kez_ctx, rate);
        assert_eq!(shodo_mana, vec![30, 20, 10, 0]);
        assert_eq!(
            ability_current_costs(shodo, &kez_ctx, Some(4), Some(0), &shodo_mana, &shodo_cd).0,
            None
        );
        assert_eq!(
            ability_current_costs(shodo, &kez_ctx, Some(4), None, &shodo_mana, &shodo_cd).0,
            None
        );

        // 3. Enchantress Impetus: cooldown 6 / 4 / 2 / 0 (4.8 / 3.2 / 1.6 / 0 with Octarine).
        // Live 7029 preserves trailing `0` in the bottom row and hides top-right cooldown at Lv4.
        let impetus = ability("enchantress_impetus");
        let ench_base = HeroBonusContext::of_hero(HeroId::ENCHANTRESS);
        let (imp_mana, imp_cd) = ability_costs(impetus, &ench_base, rate);
        assert_eq!(imp_mana, vec![40, 45, 50, 55]);
        assert_eq!(fmt(&imp_cd), vec!["6", "4", "2", "0"]);
        assert_eq!(
            ability_current_costs(impetus, &ench_base, Some(3), Some(50), &imp_mana, &imp_cd),
            (Some(50), Some(20))
        );
        assert_eq!(
            ability_current_costs(impetus, &ench_base, Some(4), Some(55), &imp_mana, &imp_cd),
            (Some(55), None)
        );
        let ench_oct = HeroBonusContext {
            growth: Growth::of_hero(HeroId::ENCHANTRESS),
            cast_rates: Some((8_000, 10_000)),
        };
        let (imp_mana_oct, imp_cd_oct) = ability_costs(impetus, &ench_oct, rate);
        assert_eq!(fmt(&imp_cd_oct), vec!["4.8", "3.2", "1.6", "0"]);
        assert_eq!(
            ability_current_costs(
                impetus,
                &ench_oct,
                Some(4),
                Some(55),
                &imp_mana_oct,
                &imp_cd_oct,
            ),
            (Some(55), None)
        );

        // 4. Outworld Destroyer Arcane Orb (4.5 / 3 / 1.5 / 0) and Monkey King Tree Dance
        // (0.9 / 0.6 / 0.3 / 0) also preserve trailing `0` and hide top-right cooldown at Lv4.
        let orb = ability("obsidian_destroyer_arcane_orb");
        let od_ctx = HeroBonusContext::of_hero(HeroId::OBSIDIAN_DESTROYER);
        let (orb_mana, orb_cd) = ability_costs(orb, &od_ctx, rate);
        assert_eq!(fmt(&orb_cd), vec!["4.5", "3", "1.5", "0"]);
        assert_eq!(
            ability_current_costs(orb, &od_ctx, Some(4), None, &orb_mana, &orb_cd).1,
            None
        );

        let tree_dance = ability("monkey_king_tree_dance");
        let mk_ctx = HeroBonusContext::of_hero(HeroId::MONKEY_KING);
        let (td_mana, td_cd) = ability_costs(tree_dance, &mk_ctx, rate);
        assert_eq!(fmt(&td_cd), vec!["0.9", "0.6", "0.3", "0"]);
        assert_eq!(
            ability_current_costs(tree_dance, &mk_ctx, Some(4), None, &td_mana, &td_cd).1,
            None
        );

        // 5. Talent-granted charge abilities without a separate restore key (Dark Seer Ion Shell,
        // Tiny Toss) hide top-right cooldown once the charge talent is learned while keeping the
        // bottom restore cooldown scaled with CDR.
        let ion_shell = ability("dark_seer_ion_shell");
        let ds_talent_idx = hero_data(HeroId::DARK_SEER)
            .unwrap()
            .talents
            .iter()
            .position(|&k| k == "special_bonus_unique_dark_seer_14")
            .unwrap() as u8;
        let ds_base = HeroBonusContext::of_hero(HeroId::DARK_SEER);
        let (ds_mana, ds_cd) = ability_costs(ion_shell, &ds_base, rate);
        assert_eq!(fmt(&ds_cd), vec!["9"]);
        assert_eq!(
            ability_current_costs(ion_shell, &ds_base, Some(4), Some(130), &ds_mana, &ds_cd),
            (Some(130), Some(90))
        );
        let ds_charged_oct = HeroBonusContext {
            growth: Growth {
                hero: Some(HeroId::DARK_SEER),
                hero_level: 25,
                learned_talents: Talents {
                    bits: 1u8 << ds_talent_idx,
                },
                ..Growth::default()
            },
            cast_rates: Some((8_000, 10_000)),
        };
        let (ds_mana_oct, ds_cd_oct) = ability_costs(ion_shell, &ds_charged_oct, rate);
        assert_eq!(fmt(&ds_cd_oct), vec!["7.2"]);
        assert_eq!(
            ability_current_costs(
                ion_shell,
                &ds_charged_oct,
                Some(4),
                Some(130),
                &ds_mana_oct,
                &ds_cd_oct,
            ),
            (Some(130), None)
        );

        let toss = ability("tiny_toss");
        let tiny_talent_idx = hero_data(HeroId::TINY)
            .unwrap()
            .talents
            .iter()
            .position(|&k| k == "special_bonus_unique_tiny_2")
            .unwrap() as u8;
        let tiny_charged = HeroBonusContext::of_growth(Growth {
            hero: Some(HeroId::TINY),
            hero_level: 25,
            learned_talents: Talents {
                bits: 1u8 << tiny_talent_idx,
            },
            ..Growth::default()
        });
        let (toss_mana, toss_cd) = ability_costs(toss, &tiny_charged, rate);
        assert_eq!(fmt(&toss_cd), vec!["20", "17", "14", "11"]);
        assert_eq!(
            ability_current_costs(
                toss,
                &tiny_charged,
                Some(4),
                Some(125),
                &toss_mana,
                &toss_cd
            ),
            (Some(125), None)
        );
    }

    #[test]
    fn fractional_talent_mana_costs_truncate_without_panicking() {
        use alloc::vec;
        let rate = TickRate::DOTA;
        let ability = |key: &str| {
            dotaoss_core::ABILITIES
                .iter()
                .find(|def| def.key == key)
                .expect(key)
        };
        let talent_mask = |hero: HeroId, talent_key: &str| -> Talents {
            let idx = hero_data(hero)
                .unwrap()
                .talents
                .iter()
                .position(|&k| k == talent_key)
                .expect(talent_key) as u8;
            Talents { bits: 1u8 << idx }
        };

        // 1. Sven Storm Hammer: 110 mana with -25% talent -> 82.5 -> truncates to 82,
        // and with 30% mana cost reduction (7000 bp) -> 57.
        let storm_bolt = ability("sven_storm_bolt");
        let sven_talents = talent_mask(
            HeroId::SVEN,
            "special_bonus_unique_sven_stormhammer_cooldown",
        );
        let sven_talented = HeroBonusContext::of_growth(Growth {
            hero: Some(HeroId::SVEN),
            hero_level: 25,
            learned_talents: sven_talents,
            ..Growth::default()
        });
        let (sven_mana, _) = ability_costs(storm_bolt, &sven_talented, rate);
        assert_eq!(sven_mana, vec![82]);

        let sven_reduced = HeroBonusContext {
            cast_rates: Some((10_000, 7_000)),
            ..sven_talented
        };
        let (sven_mana_reduced, _) = ability_costs(storm_bolt, &sven_reduced, rate);
        assert_eq!(sven_mana_reduced, vec![57]);

        // 2. Drow Ranger Frost Arrows: 9/10/11/12 mana with -18% talent -> 7.38/8.2/9.02/9.84
        // -> truncates to 7/8/9/9, and with 30% mana cost reduction (7000 bp) -> 4/5/6/6.
        let frost_arrows = ability("drow_ranger_frost_arrows");
        let drow_talents = talent_mask(HeroId::DROW_RANGER, "special_bonus_unique_drow_ranger_7");
        let drow_talented = HeroBonusContext::of_growth(Growth {
            hero: Some(HeroId::DROW_RANGER),
            hero_level: 25,
            learned_talents: drow_talents,
            ..Growth::default()
        });
        let (drow_mana, _) = ability_costs(frost_arrows, &drow_talented, rate);
        assert_eq!(drow_mana, vec![7, 8, 9, 9]);

        let drow_reduced = HeroBonusContext {
            cast_rates: Some((10_000, 7_000)),
            ..drow_talented
        };
        let (drow_mana_reduced, _) = ability_costs(frost_arrows, &drow_reduced, rate);
        assert_eq!(drow_mana_reduced, vec![4, 5, 6, 6]);

        // 3. No hero ability panics in `ability_costs` when all talents, Scepter, Shard, and
        // cast-rate scaling are active together.
        for hdef in &dotaoss_core::HEROES {
            let Some(hdata) = hero_data(hdef.id) else {
                continue;
            };
            let full_ctx = HeroBonusContext {
                growth: Growth {
                    hero: Some(hdef.id),
                    hero_level: 30,
                    learned_talents: Talents { bits: u8::MAX },
                    has_scepter: true,
                    has_shard: true,
                    ..Growth::default()
                },
                cast_rates: Some((7_500, 7_000)),
            };
            for &ab_key in hdata.abilities.iter() {
                if ab_key == "generic_hidden" || ab_key.starts_with("special_bonus_") {
                    continue;
                }
                if let Some(def) = dotaoss_core::ABILITIES.iter().find(|d| d.key == ab_key) {
                    let _ = ability_costs(def, &full_ctx, rate);
                }
            }
        }
    }
}
