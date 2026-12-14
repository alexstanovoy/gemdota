//! Hover-driven stock Panorama tooltips built strictly from displayed HUD
//! state, `dotaoss_core` metadata, and mounted stock localization tables.
use crate::api::{TickRate, WorldFrame};
use alloc::{collections::BTreeMap, format, string::String, string::ToString, sync::Arc, vec::Vec};
use dotaoss_core::{Behavior, Dispel, Pierces, rules};
use dotaoss_proto::{AbilityId, Aim, EffectView, Inflictor, ItemId, PlayerView, UnitView};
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
            return buff_tooltip(ui, cursor, unit?, false, index, rate);
        }
        if let Some(index) = hud.debuff_panels().iter().position(|&id| id == cursor) {
            return buff_tooltip(ui, cursor, unit?, true, index, rate);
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
        cursor = ui.panel(cursor).ok()?.parent?;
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
    let seconds = effect.ticks_left.map(|t| ticks_to_secs(t, rate));
    Some(hud::Tooltip {
        target: target(ui, panel)?,
        side: edge(ui, panel, panel, hud::Edge::Above),
        body: hud::TooltipBody::Buff {
            name,
            description,
            seconds,
        },
    })
}

fn visible_effects(unit: &UnitView, harmful: bool) -> impl Iterator<Item = &EffectView> {
    unit.effects.iter().filter(move |e| {
        dotaoss_core::effect_def(e.id).is_some_and(|d| !d.hidden && d.harmful == harmful)
    })
}
