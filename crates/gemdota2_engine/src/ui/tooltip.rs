//! Hover-driven stock Panorama tooltips built strictly from displayed HUD
//! state, `dotaoss_core` metadata, and mounted stock localization tables.
use crate::api::{TickRate, WorldFrame};
use alloc::{
    boxed::Box, collections::BTreeMap, format, string::String, string::ToString, sync::Arc,
    vec::Vec,
};
use dotaoss_core::{
    Behavior, Dec, Dispel, EffectSource, EffectStat, Laying, Pierces, ability_data, effect_source,
    effect_stat, rules,
};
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
                side: edge(ui, cursor, anchor, hud::Edge::Above),
                body: hud::TooltipBody::Item(details),
            });
        }
        if let Some(shop_item) = hud.shop_item_at_panel(cursor) {
            let raw_id = ItemId(u16::try_from(shop_item.get().checked_sub(1)?).ok()?);
            let player_gold = player.and_then(|p| p.gold);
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
            if let Some(cost) = art.shop.offer_cost(raw_id) {
                details.cost = Some(cost as i32);
                details.gold_deficit =
                    player_gold.and_then(|g| (cost as i32 > g).then_some(cost as i32 - g));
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
                art,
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
                art,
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
            let details = item_details(ui, ItemQuery::plain(dotaoss_core::SHARD_ITEM), rate, art)?;
            return Some(hud::Tooltip {
                target: target(ui, anchor)?,
                side: edge(ui, anchor, anchor, hud::Edge::Above),
                body: hud::TooltipBody::Item(details),
            });
        }
        if hud.aghs_panel() == Some(cursor) {
            let details =
                item_details(ui, ItemQuery::plain(dotaoss_core::SCEPTER_ITEM), rate, art)?;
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
    cooldown_tenths: &[u32],
) -> Vec<SpecialValue> {
    let mut out = table.get(key).cloned().unwrap_or_default();
    if !mana.is_empty() && !out.iter().any(|s| s.name.as_ref() == "abilitymanacost") {
        out.push(SpecialValue {
            name: Arc::from("abilitymanacost"),
            levels: mana.iter().map(|v| Arc::from(v.to_string())).collect(),
        });
    }
    if !cooldown_tenths.is_empty() && !out.iter().any(|s| s.name.as_ref() == "abilitycooldown") {
        out.push(SpecialValue {
            name: Arc::from("abilitycooldown"),
            levels: cooldown_tenths
                .iter()
                .map(|&v| Arc::from(format_tenths(v)))
                .collect(),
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
    let cooldown_tenths: Vec<u32> = if !def.cooldown_ms.is_empty() {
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
    let specials = cooked_specials(ability_specials, def.key, &mana, &cooldown_tenths);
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
        cooldown_tenths,
        cost: None,
        available_main_shop: false,
        available_secret_shop: false,
        gold_deficit: None,
        specials,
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
    fn plain(id: ItemId) -> Self {
        Self {
            id,
            level: None,
            current_mana: None,
            aim: None,
            player_gold: None,
            from_shop: false,
        }
    }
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
    let active_aim = q.aim.or(def.aim);
    let cast_key = match active_aim {
        None => "DOTA_ToolTip_Ability_Passive",
        Some(Aim::Own) => "DOTA_ToolTip_Ability_NoTarget",
        Some(Aim::Unit | Aim::Tree | Aim::Building) => "DOTA_ToolTip_Ability_Target",
        Some(Aim::Point | Aim::Vector) => "DOTA_ToolTip_Ability_Point",
    };
    let mut mana = Vec::new();
    let cost_mana = q.current_mana.unwrap_or(def.mana_cost);
    if cost_mana > 0 {
        mana.push(cost_mana.min(i32::from(u16::MAX)) as u16);
    }
    let mut cooldown_tenths = Vec::new();
    if def.cooldown > 0 {
        cooldown_tenths.push(ticks_to_tenths(def.cooldown, rate));
    }
    let specials = cooked_specials(art.ability_specials, def.key, &mana, &cooldown_tenths);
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
        lore,
        cast_type: opt_token(ui, cast_key),
        target_type: None,
        immunity: None,
        dispel: None,
        mana,
        cooldown_tenths,
        cost,
        available_main_shop: q.from_shop && cost.is_some() && !def.secret_shop,
        available_secret_shop: q.from_shop && cost.is_some() && def.secret_shop,
        gold_deficit,
        specials,
    })
}

struct BuffQuery<'a> {
    frame: &'a WorldFrame<'a>,
    panel: PanelId,
    unit: &'a UnitView,
    harmful: bool,
    index: usize,
}

fn buff_tooltip(
    ui: &Ui,
    q: BuffQuery<'_>,
    rate: TickRate,
    art: &TooltipArt<'_>,
) -> Option<hud::Tooltip> {
    let effect = visible_effects(q.unit, q.harmful).nth(q.index)?;
    let def = dotaoss_core::effect_def(effect.id)?;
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
    let mut specials = inflictor_key
        .and_then(|k| art.ability_specials.get(k))
        .cloned()
        .unwrap_or_default();
    if let Some(key) = inflictor_key {
        append_core_ability_specials(key, &mut specials);
    }
    if let Some(raw_desc) = ui.locale().get(&description) {
        synthesize_modifier_properties(raw_desc, q.unit, caster, effect, level, &mut specials);
    }
    let seconds = effect.ticks_left.map(|t| ticks_to_secs(t.count(), rate));
    Some(hud::Tooltip {
        target: target(ui, q.panel)?,
        side: edge(ui, q.panel, q.panel, hud::Edge::Above),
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

fn append_core_ability_specials(key: &str, specials: &mut Vec<SpecialValue>) {
    let Some(data) = ability_data(key) else {
        return;
    };
    for value in data.values {
        if value.levels.is_empty()
            || specials
                .iter()
                .any(|existing| existing.name.eq_ignore_ascii_case(value.name))
        {
            continue;
        }
        let levels = value
            .levels
            .iter()
            .map(|&d| Arc::<str>::from(format_dec(d)))
            .collect();
        specials.push(SpecialValue {
            name: Arc::from(value.name),
            levels,
        });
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
        let abilities = frame
            .hero(p.slot)
            .map(|h| h.observation().abilities.as_slice())
            .or_else(|| p.kit.as_ref().map(|k| k.abilities.as_slice()))?;
        let ult = super::ultimate(abilities)?;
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
}
