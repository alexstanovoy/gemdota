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
    let mut cooldown = Vec::new();
    if def.cooldown > 0 {
        cooldown.push(ticks_to_secs(def.cooldown, rate));
    }
    let specials = cooked_specials(art.ability_specials, def.key, &mana, &cooldown);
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
        cooldown,
        cost,
        available_main_shop: q.from_shop && cost.is_some() && !def.secret_shop,
        available_secret_shop: q.from_shop && cost.is_some() && def.secret_shop,
        gold_deficit,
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
        _ => {
            let stem = super::modifier_stem(def.key);
            if let Some(ab) = AbilityId::from_key(stem)
                && let Some(adef) = dotaoss_core::ability_def(ab)
            {
                let lvl = unit
                    .abilities
                    .iter()
                    .find(|a| a.id == ab)
                    .and_then(|a| a.level)
                    .map(u16::from)
                    .filter(|&l| l > 0)
                    .or(Some(1));
                (Some(adef.key), lvl)
            } else if let Some(it) = dotaoss_core::item_by_key(stem)
                .or_else(|| dotaoss_core::item_by_key(&format!("item_{stem}")))
                && let Some(idef) = dotaoss_core::item_def(it)
            {
                (Some(idef.key), Some(1))
            } else {
                (None, None)
            }
        }
    };
    let mut specials = inflictor_key
        .and_then(|k| art.ability_specials.get(k))
        .cloned()
        .unwrap_or_default();
    if let Some(raw_desc) = ui.locale().get(&description) {
        synthesize_modifier_properties(raw_desc, unit, effect, level, &mut specials);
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

fn special_value_at(
    specials: &[SpecialValue],
    level: Option<u16>,
    needles: &[&str],
) -> Option<String> {
    let idx = level
        .and_then(|l| usize::from(l).checked_sub(1))
        .unwrap_or(0);
    for needle in needles {
        if let Some(sv) = specials
            .iter()
            .find(|s| s.name.to_ascii_lowercase().contains(needle) && !s.levels.is_empty())
        {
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

fn synthesize_modifier_properties(
    raw_desc: &str,
    unit: &UnitView,
    effect: &EffectView,
    level: Option<u16>,
    specials: &mut Vec<SpecialValue>,
) {
    let bytes = raw_desc.as_bytes();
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
        let resolved: String = match prop.as_str() {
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
            "PHYSICAL_ARMOR_BONUS" => {
                special_value_at(specials, level, &["bonus_armor", "armor_bonus", "armor"])
                    .unwrap_or_else(|| {
                        effect.stacks.map_or_else(
                            || unit.armor.to_int().max(0).to_string(),
                            |s| s.to_string(),
                        )
                    })
            }
            "HEALTH_REGEN_CONSTANT" => special_value_at(
                specials,
                level,
                &["bonus_hp_regen", "health_regen", "hp_regen", "regen"],
            )
            .unwrap_or_else(|| unit.hp_regen.to_int().max(0).to_string()),
            "HEALTH_REGEN_PERCENTAGE" => special_value_at(
                specials,
                level,
                &["hp_regen_pct", "health_regen_pct", "regen_pct", "heal_pct"],
            )
            .unwrap_or_else(|| {
                if unit.max_hp > 0 {
                    ((i64::from(unit.hp_regen.to_int().max(0)) * 100) / i64::from(unit.max_hp))
                        .max(1)
                        .to_string()
                } else {
                    "0".to_string()
                }
            }),
            "MANA_REGEN_TOTAL_PERCENTAGE" | "MANA_REGEN_CONSTANT" => {
                special_value_at(specials, level, &["mana_regen_pct", "mana_regen"]).unwrap_or_else(
                    || {
                        if unit.max_mana > 0 {
                            ((i64::from(unit.mana_regen.to_int().max(0)) * 100)
                                / i64::from(unit.max_mana))
                            .max(1)
                            .to_string()
                        } else {
                            "0".to_string()
                        }
                    },
                )
            }
            "TOOLTIP" | "TOOLTIP2" => effect
                .stacks
                .map(|s| s.to_string())
                .or_else(|| {
                    specials
                        .first()
                        .and_then(|s| s.levels.first())
                        .map(|v| v.as_ref().to_string())
                })
                .unwrap_or_else(|| "0".to_string()),
            _ => {
                let needles: &[&str] = if prop.contains("MOVESPEED") {
                    &["move_speed", "movespeed", "slow", "speed"]
                } else if prop.contains("ATTACKSPEED") {
                    &["attack_speed", "attackspeed"]
                } else if prop.contains("DAMAGE") {
                    &["bonus_damage", "damage"]
                } else if prop.contains("MAGICAL_RESISTANCE") {
                    &["magic_resist", "magical_resist"]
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
        };
        specials.push(SpecialValue {
            name: Arc::from(key_lower),
            levels: alloc::vec![Arc::from(resolved)],
        });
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
