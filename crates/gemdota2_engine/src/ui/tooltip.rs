//! Hover-driven stock Panorama tooltips built strictly from displayed HUD
//! state, `dotaoss_core` metadata, and mounted stock localization tables.
use crate::api::{TickRate, WorldFrame};
use alloc::{
    boxed::Box, collections::BTreeMap, format, string::String, string::ToString, sync::Arc,
    vec::Vec,
};
use dotaoss_core::{Behavior, Dispel, Pierces, rules};
use dotaoss_proto::{
    AbilityId, Aim, Attribute, DamageKind, EffectView, Fixed, Inflictor, ItemId, PlayerView,
    UnitView,
};
use gemdota2_ui::{Image, LocKey, PanelId, SpecialValue, Target, Ui, hud};

pub(super) struct TooltipArt<'a> {
    pub ability_icons: &'a BTreeMap<AbilityId, Image>,
    pub item_icons: &'a BTreeMap<ItemId, Image>,
    pub ability_specials: &'a BTreeMap<String, Vec<SpecialValue>>,
    pub ability_hosts: &'a [PanelId],
    pub ability_buttons: &'a [PanelId],
    pub abilities: &'a [hud::AbilitySlot],
    pub item_hosts: &'a [PanelId],
    pub item_buttons: &'a [PanelId],
    pub shop: &'a super::shop::Shop,
    pub flipped: bool,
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
            let ability = unit?.abilities.iter().filter(|a| a.visible).nth(index)?;
            let anchor = *art.ability_buttons.get(index)?;
            let query = AbilityQuery {
                id: ability.id,
                level: ability.level.map(u16::from),
                current_mana: ability.mana_cost,
                aim: ability.aim,
                passive: ability.passive,
            };
            let details =
                ability_details(ui, query, rate, art.ability_icons, art.ability_specials)?;
            // Use the freshly computed action bound in this same frame so hovering across an
            // action revision update never triggers a 1-frame stale-rebind close/reappear flicker.
            let action = art.abilities.get(index).and_then(|s| s.action);
            return Some(hud::Tooltip {
                target: Target {
                    panel: anchor,
                    action,
                },
                side: edge(ui, cursor, anchor, hud::Edge::Above),
                body: hud::TooltipBody::Ability(details),
            });
        }
        if let Some(index) = art.item_hosts.iter().position(|&id| id == cursor) {
            let anchor = *art.item_buttons.get(index)?;
            let actor = unit?;
            let (item_id, level, mana_cost, aim) = if index < 9 {
                let item = actor.items.get(index)?.as_ref()?;
                (
                    item.id,
                    Some(u16::from(item.level)),
                    Some(item.mana_cost),
                    item.aim,
                )
            } else if index == 9 {
                let item = actor.town_portal.as_ref()?;
                (
                    item.id,
                    Some(u16::from(item.level)),
                    Some(item.mana_cost),
                    item.aim,
                )
            } else {
                let neutral = actor.neutral.as_ref()?;
                (neutral.artifact, None, neutral.mana_cost, None)
            };
            let details = item_details(ui, item_id, level, mana_cost, aim, rate, art)?;
            return Some(hud::Tooltip {
                target: target(ui, anchor)?,
                side: edge(ui, cursor, anchor, hud::Edge::Above),
                body: hud::TooltipBody::Item(details),
            });
        }
        if let Some(shop_item) = hud.shop_item_at_panel(cursor) {
            let raw_id = ItemId(u16::try_from(shop_item.get().checked_sub(1)?).ok()?);
            let mut details = item_details(ui, raw_id, Some(1), None, None, rate, art)?;
            if let Some(cost) = art.shop.offer_cost(raw_id) {
                details.cost = Some(cost as i32);
            }
            let fallback = if art.flipped {
                hud::Edge::Right
            } else {
                hud::Edge::Left
            };
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, fallback),
                body: hud::TooltipBody::Item(details),
            });
        }
        if let Some(index) = hud.buff_panels().iter().position(|&id| id == cursor) {
            return buff_tooltip(ui, cursor, unit?, false, index, rate, art);
        }
        if let Some(index) = hud.debuff_panels().iter().position(|&id| id == cursor) {
            return buff_tooltip(ui, cursor, unit?, true, index, rate, art);
        }
        if cursor == hud.gold_panel() {
            let p = player?;
            let total = p.gold.unwrap_or(0);
            let reliable = p.reliable_gold.unwrap_or(0).clamp(0, total.max(0));
            let unreliable = total.saturating_sub(reliable);
            let buyback_cost = p.buyback.map_or(0, |b| b.cost);
            let death_cost = p.death_cost.unwrap_or(0);
            let death_seconds = p.death_time.map_or(0, |t| ticks_to_secs(t, rate));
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
                    cooldown_seconds: glyph.ready_after.map_or(0, |t| ticks_to_secs(t, rate)),
                    use_cooldown_seconds: span_to_secs(rules::GLYPH_USE_COOLDOWN),
                    base_cooldown_seconds: span_to_secs(rules::GLYPH_RECHARGE),
                },
            });
        }
        if cursor == hud.scan_panel() {
            let scan = frame.scan()?;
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
                    cooldown_seconds: 0,
                    base_cooldown_seconds: span_to_secs(rules::SCAN_RECHARGE),
                },
            });
        }
        if hud.innate_panel() == Some(cursor) {
            let hero = player.and_then(|p| dotaoss_core::hero_def(p.hero))?;
            let innate_id = hero.innate?;
            let def = dotaoss_core::ability_def(innate_id)?;
            let query = AbilityQuery {
                id: innate_id,
                level: Some(1),
                current_mana: None,
                aim: def.aim,
                passive: def.passive,
            };
            let details =
                ability_details(ui, query, rate, art.ability_icons, art.ability_specials)?;
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, hud::Edge::Above),
                body: hud::TooltipBody::Ability(details),
            });
        }
        if hud.aghs_shard_panel() == Some(cursor) {
            let anchor = hud.aghs_panel().unwrap_or(cursor);
            let details = item_details(ui, dotaoss_core::SHARD_ITEM, None, None, None, rate, art)?;
            return Some(hud::Tooltip {
                target: target(ui, anchor)?,
                side: edge(ui, anchor, anchor, hud::Edge::Above),
                body: hud::TooltipBody::Item(details),
            });
        }
        if hud.aghs_panel() == Some(cursor) {
            let details =
                item_details(ui, dotaoss_core::SCEPTER_ITEM, None, None, None, rate, art)?;
            return Some(hud::Tooltip {
                target: target(ui, cursor)?,
                side: edge(ui, cursor, cursor, hud::Edge::Above),
                body: hud::TooltipBody::Item(details),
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
            && let Some(tip) = resolve_xml_handler(ui, cursor, handler, frame, unit, rate)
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
    rate: TickRate,
) -> Option<hud::Tooltip> {
    let trimmed = handler.trim();
    if trimmed.contains("DOTAHUDShowDamageArmorTooltip") {
        let info = unit_damage_armor(unit?, rate);
        return Some(hud::Tooltip {
            target: target(ui, panel)?,
            side: edge(ui, panel, panel, hud::Edge::Above),
            body: hud::TooltipBody::UnitDamageArmor(Box::new(info)),
        });
    }
    if trimmed.contains("DOTAHUDShowRoshanTimerTooltip") {
        let roshan = super::controls::compute_boss_timers(frame).roshan?;
        let text_key = match roshan.status {
            hud::RoshanStatus::Alive => "DOTA_Tooltip_RoshanTimerMessage_RoshanIsAlive",
            hud::RoshanStatus::BaseTimer => "DOTA_Tooltip_RoshanTimerMessage_BaseTime",
            hud::RoshanStatus::VariableTimer => "DOTA_Tooltip_RoshanTimerMessage_VariableTime",
            hud::RoshanStatus::AegisHeld => "DOTA_Tooltip_RoshanTimerMessage_AegisHeld",
        };
        let text = opt_token(ui, text_key)?;
        let title = opt_token(ui, "dota_page_match_details_kill_info_roshan");
        return Some(hud::Tooltip {
            target: target(ui, panel)?,
            side: edge(ui, panel, panel, hud::Edge::Right),
            body: hud::TooltipBody::Text {
                title,
                text,
                style_class: None,
            },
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
        ((u64::from(unit.attack_time) + 5) / 10).min(u64::from(i32::MAX as u32)) as i32;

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
    let dota_rate =
        dotaoss_proto::TickRate::new(rate.hz()).unwrap_or(dotaoss_proto::TickRate::DOTA);
    let attr_regen = dotaoss_core::attribute_regen_at(attrs, dota_rate);
    let per_sec = i64::from(dota_rate.per_second());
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
        .div_ceil(u32::from(rate.hz()))
        .min(u32::from(u16::MAX)) as u16
}

fn opt_token(ui: &Ui, key: &str) -> Option<LocKey> {
    ui.token(key).ok()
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

fn cooked_specials(
    table: &BTreeMap<String, Vec<SpecialValue>>,
    key: &str,
    mana: &[u16],
    cooldown: &[u16],
) -> Vec<SpecialValue> {
    let mut out = table.get(key).cloned().unwrap_or_default();
    if !mana.is_empty() && !out.iter().any(|s| s.name.as_ref() == "abilitymanacost") {
        out.push(SpecialValue {
            name: Arc::from("abilitymanacost"),
            levels: mana.iter().map(|v| Arc::from(v.to_string())).collect(),
        });
    }
    if !cooldown.is_empty() && !out.iter().any(|s| s.name.as_ref() == "abilitycooldown") {
        out.push(SpecialValue {
            name: Arc::from("abilitycooldown"),
            levels: cooldown.iter().map(|v| Arc::from(v.to_string())).collect(),
        });
    }
    out
}

fn ability_details(
    ui: &Ui,
    q: AbilityQuery,
    rate: TickRate,
    icons: &BTreeMap<AbilityId, Image>,
    ability_specials: &BTreeMap<String, Vec<SpecialValue>>,
) -> Option<hud::Details> {
    let def = dotaoss_core::ability_def(q.id)?;
    let prefix = format!("DOTA_Tooltip_ability_{}", def.key);
    let name = opt_token(ui, &prefix)?;
    let description = opt_token(ui, &format!("{prefix}_Description"));
    let lore = opt_token(ui, &format!("{prefix}_Lore"));
    let cast_key = if q.passive {
        "DOTA_ToolTip_Ability_Passive"
    } else if def.behavior.has(Behavior::CHANNELLED) {
        "DOTA_ToolTip_Ability_Channeled"
    } else if def.behavior.has(Behavior::TOGGLE) {
        "DOTA_ToolTip_Ability_Toggle"
    } else {
        match q.aim {
            Aim::Own => "DOTA_ToolTip_Ability_NoTarget",
            Aim::Unit | Aim::Tree | Aim::Building => "DOTA_ToolTip_Ability_Target",
            Aim::Point | Aim::Vector => "DOTA_ToolTip_Ability_Point",
        }
    };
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
    let mut mana: Vec<u16> = def
        .mana
        .iter()
        .copied()
        .filter(|&v| v > 0)
        .map(|v| v.min(i32::from(u16::MAX)) as u16)
        .collect();
    if mana.is_empty()
        && let Some(cost) = q.current_mana
        && cost > 0
    {
        mana.push(cost.min(i32::from(u16::MAX)) as u16);
    }
    let cooldown: Vec<u16> = if !def.cooldown_ms.is_empty() {
        def.cooldown_ms
            .iter()
            .filter(|ms| ms.0 > 0)
            .map(|ms| ms.0.div_ceil(1000).min(u32::from(u16::MAX)) as u16)
            .collect()
    } else {
        def.cooldown
            .iter()
            .copied()
            .filter(|&t| t > 0)
            .map(|t| ticks_to_secs(t, rate))
            .collect()
    };
    let specials = cooked_specials(ability_specials, def.key, &mana, &cooldown);
    Some(hud::Details {
        name: Some(name),
        level: q.level.filter(|&n| n > 0),
        icon: icons.get(&q.id).cloned(),
        description,
        lore,
        cast_type: opt_token(ui, cast_key),
        target_type: None,
        immunity: immunity_key.and_then(|k| opt_token(ui, k)),
        dispel: dispel_key.and_then(|k| opt_token(ui, k)),
        mana,
        cooldown,
        cost: None,
        specials,
    })
}

fn item_details(
    ui: &Ui,
    id: ItemId,
    level: Option<u16>,
    current_mana: Option<i32>,
    aim: Option<Aim>,
    rate: TickRate,
    art: &TooltipArt<'_>,
) -> Option<hud::Details> {
    let def = dotaoss_core::item_def(id)?;
    let prefix = format!("DOTA_Tooltip_ability_{}", def.key);
    let name = opt_token(ui, &prefix)?;
    let description = opt_token(ui, &format!("{prefix}_Description"));
    let lore = opt_token(ui, &format!("{prefix}_Lore"));
    let active_aim = aim.or(def.aim);
    let cast_key = match active_aim {
        None => "DOTA_ToolTip_Ability_Passive",
        Some(Aim::Own) => "DOTA_ToolTip_Ability_NoTarget",
        Some(Aim::Unit | Aim::Tree | Aim::Building) => "DOTA_ToolTip_Ability_Target",
        Some(Aim::Point | Aim::Vector) => "DOTA_ToolTip_Ability_Point",
    };
    let mut mana = Vec::new();
    let cost_mana = current_mana.unwrap_or(def.mana_cost);
    if cost_mana > 0 {
        mana.push(cost_mana.min(i32::from(u16::MAX)) as u16);
    }
    let mut cooldown = Vec::new();
    if def.cooldown > 0 {
        cooldown.push(ticks_to_secs(def.cooldown, rate));
    }
    let specials = cooked_specials(art.ability_specials, def.key, &mana, &cooldown);
    Some(hud::Details {
        name: Some(name),
        level: level.filter(|&n| n > 0),
        icon: art.item_icons.get(&id).cloned(),
        description,
        lore,
        cast_type: opt_token(ui, cast_key),
        target_type: None,
        immunity: None,
        dispel: None,
        mana,
        cooldown,
        cost: (def.cost > 0).then_some(def.cost),
        specials,
    })
}

fn buff_tooltip(
    ui: &Ui,
    panel: PanelId,
    unit: &UnitView,
    harmful: bool,
    index: usize,
    rate: TickRate,
    art: &TooltipArt<'_>,
) -> Option<hud::Tooltip> {
    let effect = visible_effects(unit, harmful).nth(index)?;
    let def = dotaoss_core::effect_def(effect.id)?;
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
    let (inflictor_key, level) = match effect.inflictor {
        Some(Inflictor::Ability(ab)) => {
            let key = dotaoss_core::ability_def(ab).map(|a| a.key);
            let lvl = unit
                .abilities
                .iter()
                .find(|a| a.id == ab)
                .and_then(|a| a.level)
                .map(u16::from)
                .filter(|&l| l > 0);
            (key, lvl)
        }
        Some(Inflictor::Item(it)) => (dotaoss_core::item_def(it).map(|i| i.key), Some(1)),
        _ => (None, None),
    };
    let mut specials = inflictor_key
        .and_then(|k| art.ability_specials.get(k))
        .cloned()
        .unwrap_or_default();
    if let Some(raw_desc) = ui.locale().get(&description) {
        append_modifier_property_specials(raw_desc, effect, unit, level, &mut specials);
    }
    let seconds = effect.ticks_left.map(|t| ticks_to_secs(t, rate));
    Some(hud::Tooltip {
        target: target(ui, panel)?,
        side: edge(ui, panel, panel, hud::Edge::Above),
        body: hud::TooltipBody::Buff {
            name,
            description,
            seconds,
            level,
            specials,
        },
    })
}

/// Resolve stock Dota `%dMODIFIER_PROPERTY_*%` / `%fMODIFIER_PROPERTY_*%` placeholders generically
/// from effect stack counts, cooked inflictor ability specials, and live unit attribute deltas.
fn append_modifier_property_specials(
    raw: &str,
    effect: &EffectView,
    unit: &UnitView,
    level: Option<u16>,
    specials: &mut Vec<SpecialValue>,
) {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        let start = i + 1;
        let Some(rel_end) = bytes[start..].iter().position(|&b| b == b'%') else {
            break;
        };
        let end = start + rel_end;
        if end == start {
            i = end + 1;
            continue;
        }
        let token = &raw[start..end];
        let lower = token.to_ascii_lowercase();
        if let Some(prop) = lower
            .strip_prefix("dmodifier_property_")
            .or_else(|| lower.strip_prefix("fmodifier_property_"))
            && !specials.iter().any(|s| s.name.as_ref() == lower)
        {
            let resolved = resolve_modifier_property(prop, effect, unit, level, specials);
            specials.push(SpecialValue {
                name: Arc::from(lower),
                levels: alloc::vec![Arc::from(resolved)],
            });
        }
        i = end + 1;
    }
}

fn resolve_modifier_property(
    prop: &str,
    effect: &EffectView,
    unit: &UnitView,
    level: Option<u16>,
    specials: &[SpecialValue],
) -> String {
    if let Some(stacks) = effect.stacks {
        return stacks.to_string();
    }
    let keywords: &[&str] = if prop.contains("strength") {
        &["strength", "str"]
    } else if prop.contains("agility") {
        &["agility", "agi"]
    } else if prop.contains("intellect") {
        &["intellect", "int"]
    } else if prop.contains("armor") {
        &["armor"]
    } else if prop.contains("movespeed") {
        &["movespeed", "move_speed", "speed", "slow"]
    } else if prop.contains("attackspeed") {
        &["attack_speed", "attackspeed"]
    } else if prop.contains("damage") {
        &["damage", "dmg"]
    } else if prop.contains("magical_resistance") {
        &["magic_resist", "magical_resist", "resistance"]
    } else if prop.contains("health_regen") || prop.contains("hp_regen") {
        &["regen", "health_regen"]
    } else if prop.contains("mana_regen") {
        &["mana_regen", "regen"]
    } else if prop.contains("evasion") {
        &["evasion"]
    } else if prop.contains("cast_range") {
        &["cast_range", "range"]
    } else if prop.contains("attack_range") {
        &["attack_range", "range"]
    } else if prop.contains("cooldown") {
        &["cooldown"]
    } else if prop.contains("lifesteal") {
        &["lifesteal"]
    } else if prop.contains("health") {
        &["health", "hp"]
    } else if prop.contains("mana") {
        &["mana"]
    } else {
        &[]
    };
    let idx = level.unwrap_or(1).saturating_sub(1) as usize;
    for kw in keywords {
        if let Some(spec) = specials.iter().find(|s| s.name.contains(kw))
            && let Some(val) = spec.levels.get(idx).or_else(|| spec.levels.last())
        {
            return val.to_string();
        }
    }
    if let Some(hero_id) = unit.hero
        && let Some(def) = dotaoss_core::hero_def(hero_id)
    {
        let base = dotaoss_core::attributes_at_level(def.unit, unit.level);
        if prop.contains("strength") {
            return (unit.attributes.strength.to_int() - base.strength.to_int())
                .max(0)
                .to_string();
        }
        if prop.contains("agility") {
            return (unit.attributes.agility.to_int() - base.agility.to_int())
                .max(0)
                .to_string();
        }
        if prop.contains("intellect") {
            return (unit.attributes.intelligence.to_int() - base.intelligence.to_int())
                .max(0)
                .to_string();
        }
    }
    String::from("0")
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
        let abilities = frame
            .hero(p.slot)
            .map(|h| h.observation().abilities.as_slice())
            .or_else(|| p.kit.as_ref().map(|k| k.abilities.as_slice()))?;
        let ult = abilities
            .iter()
            .find(|a| dotaoss_core::ability_def(a.id).is_some_and(|d| d.ultimate))
            .or_else(|| abilities.iter().rfind(|a| a.visible))?;
        if ult.level.unwrap_or(0) > 0 {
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
                art.ability_specials,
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

fn visible_effects(unit: &UnitView, harmful: bool) -> impl Iterator<Item = &EffectView> {
    unit.effects.iter().filter(move |e| {
        dotaoss_core::effect_def(e.id).is_some_and(|d| !d.hidden && d.harmful == harmful)
    })
}
