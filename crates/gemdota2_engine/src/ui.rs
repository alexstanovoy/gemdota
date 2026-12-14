//! One binding for the stock HUD. Data comes from the displayed cut.
//! The latest observation participates in command admission only.
mod controls;
mod shop;
mod tooltip;
use crate::api::{
    Action, Input, Instant, LobbyView, MatchSnapshot, Outcome, Phase, Presented, TickRate,
    WorldFrame,
};
use crate::input::Binding;
use alloc::{collections::BTreeMap, string::String, sync::Arc, vec::Vec};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Aim, Audience, Body, DamageKind, Fixed, Heard, HeroId, Inflictor,
    ItemId, ItemView, PlayerView, SlotId, Speaker, Target, Team, UnitView,
};
use gemdota2_assets::AbilitySpecials;
use gemdota2_ui::{
    ActionId, Error, Image, LocKey, PanelId, PlayerText, Pointer, PointerEvent, Ratio, Ui, UiTime,
    Viewport, Work, hud,
};
pub use shop::{Purchase, PurchaseAvailability, Quote, QuoteParts};

// Ability buttons use 0..N, topbar focus portraits use TOP_FOCUS_BASE + slot,
// shop products use 1<<16 + item, and native controls use u32::MAX - idx.
const TOP_FOCUS_BASE: u32 = 1 << 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DisplayedHud {
    pub stamp: Presented,
    pub command_seat: Option<SlotId>,
}

pub enum HudPress {
    Scan(Presented, dotaoss_proto::SlotId),
    Ability(AbilityPress),
    Command(Input),
}

pub struct AbilityPress {
    pub(crate) stamp: Presented,
    pub(crate) binding: Binding,
}

impl AbilityPress {
    pub fn aim(&self) -> Aim {
        self.binding.aim
    }
    pub fn cast(self, target: Target) -> Input {
        Input::Play(self.stamp, Action::Cast(self.binding.slot, target))
    }
}

struct Button {
    panel: PanelId,
    binding: Option<Binding>,
    revision: u64,
}

/// Capture the disclosed speaker at receipt. A replacement in the same seat
/// cannot become the author of an earlier line.
pub struct ChatLine {
    pub at: Instant,
    pub heard: Heard,
    message: Option<hud::Message>,
}

impl ChatLine {
    pub(crate) fn new(at: Instant, heard: Heard, lobby: LobbyView<'_>) -> Result<Self, Error> {
        let sender = match &heard.from {
            Speaker::Seat(slot) => lobby
                .seats
                .iter()
                .find(|row| row.slot == *slot)
                .map(|row| row.name.as_str()),
            Speaker::Spectator(name) => Some(name.as_str()),
        };
        let message = match (&heard.line.body, sender) {
            (Body::Text(body), Some(sender)) => Some(hud::Message {
                channel: match heard.line.to {
                    Audience::All => hud::Channel::All,
                    Audience::Team => hud::Channel::Allies,
                    Audience::Spectators => hud::Channel::Spectator,
                },
                body: PlayerText::new(body)?,
                sender: PlayerText::new(sender)?,
                expired: false,
            }),
            _ => None,
        };
        Ok(Self { at, heard, message })
    }
}

pub struct MatchHud {
    controls: controls::Controls,
    shop: shop::Shop,
    messages: Vec<hud::Message>,
    hud: hud::Hud,
    buttons: Vec<Button>,
    ability_hosts: Vec<PanelId>,
    ability_buttons: Vec<PanelId>,
    item_hosts: Vec<PanelId>,
    item_buttons: Vec<PanelId>,
    abilities: Vec<hud::AbilitySlot>,
    buffs: Vec<hud::BuffSlot>,
    shown: Option<DisplayedHud>,
    top_slots: [Option<SlotId>; 10],
    top_revision: u64,
    scores: Option<hud::Scoreboard>,
    hero_names: BTreeMap<u16, LocKey>,
    hero_portraits: BTreeMap<HeroId, Image>,
    hud_portraits: BTreeMap<HeroId, Image>,
    minimap_icons: BTreeMap<HeroId, Image>,
    ability_icons: BTreeMap<AbilityId, Image>,
    item_icons: BTreeMap<ItemId, Image>,
    ability_specials: BTreeMap<String, Vec<gemdota2_ui::SpecialValue>>,
    minimap: Option<Image>,
    map_bounds: Option<[i32; 4]>,
    flipped: bool,
}

fn ui_time(at: Instant) -> UiTime {
    UiTime::from_micros(at.nanos() / 1000)
}

impl MatchHud {
    pub fn new(hud: hud::Hud) -> Self {
        let ability_hosts = hud.ability_hosts().collect::<Vec<_>>();
        let ability_buttons = hud.ability_buttons().collect::<Vec<_>>();
        let item_hosts = hud.item_hosts().collect::<Vec<_>>();
        let item_buttons = hud.item_buttons().collect::<Vec<_>>();
        let buttons = ability_buttons
            .iter()
            .copied()
            .map(|panel| Button {
                panel,
                binding: None,
                revision: 0,
            })
            .collect::<Vec<_>>();
        Self {
            controls: Default::default(),
            shop: Default::default(),
            messages: Vec::with_capacity(hud.chat_capacity()),
            hud,
            abilities: Vec::with_capacity(buttons.len()),
            buffs: Vec::new(),
            buttons,
            ability_hosts,
            ability_buttons,
            item_hosts,
            item_buttons,
            shown: None,
            top_slots: [None; 10],
            top_revision: 0,
            scores: None,
            hero_names: BTreeMap::new(),
            hero_portraits: BTreeMap::new(),
            hud_portraits: BTreeMap::new(),
            minimap_icons: BTreeMap::new(),
            ability_icons: BTreeMap::new(),
            item_icons: BTreeMap::new(),
            ability_specials: BTreeMap::new(),
            minimap: None,
            map_bounds: None,
            flipped: false,
        }
    }

    /// Supply stock portrait, spell icon, and minimap images resolved from a mounted pack.
    pub fn set_art(
        &mut self,
        hero_portraits: BTreeMap<HeroId, Image>,
        ability_icons: BTreeMap<AbilityId, Image>,
        minimap: Option<Image>,
    ) {
        self.hero_portraits = hero_portraits;
        self.ability_icons = ability_icons;
        self.minimap = minimap;
    }

    /// Supply stock selection portraits, minimap hero icons, item icons, and cooked minimap bounds.
    pub fn set_extra_art(
        &mut self,
        hud_portraits: BTreeMap<HeroId, Image>,
        minimap_icons: BTreeMap<HeroId, Image>,
        item_icons: BTreeMap<ItemId, Image>,
        map_bounds: Option<[i32; 4]>,
    ) {
        self.hud_portraits = hud_portraits;
        self.minimap_icons = minimap_icons;
        self.item_icons = item_icons;
        self.map_bounds = map_bounds;
    }

    /// Supply cooked ability/item KV special values for generic `%var%` tooltip expansion.
    /// Pre-converts into shared `Arc<str>` slices once so hovering incurs zero per-frame allocations.
    pub fn set_ability_specials(&mut self, ability_specials: AbilitySpecials) {
        self.ability_specials = ability_specials
            .entries
            .into_iter()
            .map(|entry| {
                let converted = entry
                    .values
                    .into_iter()
                    .filter(|val| !val.levels.is_empty())
                    .map(|val| gemdota2_ui::SpecialValue {
                        name: Arc::from(val.name.as_str()),
                        levels: val.levels.iter().map(|s| Arc::from(s.as_str())).collect(),
                    })
                    .collect();
                (entry.key, converted)
            })
            .collect();
    }

    /// Register natural display dimensions for a stock Panorama image so CSS aspect rules resolve.
    pub fn register_image_size(&mut self, path: &str, size: [u16; 2]) {
        self.hud.ui.register_image_size(path, size);
    }

    /// Return every stock image path referenced by mounted HUD layouts, CSS, and masks.
    pub fn stock_image_paths(&self) -> Vec<String> {
        self.hud.ui.stock_image_paths()
    }

    /// Convenience constant for `MatchHud::bind` when no live shop quotes apply.
    pub const NO_QUOTES: Option<fn(ItemId) -> Quote> = None;

    pub(crate) fn displayed(&self) -> Option<DisplayedHud> {
        self.shown
    }

    pub fn displayed_stamp(&self) -> Option<Presented> {
        self.shown.map(|d| d.stamp)
    }

    pub fn ui(&self) -> &Ui {
        &self.hud.ui
    }

    pub fn resize(&mut self, viewport: Viewport) {
        self.hud.resize(viewport);
    }

    pub fn flip(&mut self, right: bool) {
        self.flipped = right;
    }

    pub fn show_scores(&mut self, visible: bool) {
        if visible {
            self.scores.get_or_insert_default();
        } else {
            self.scores = None;
        }
    }

    #[must_use]
    pub fn scores_open(&self) -> bool {
        self.scores.is_some()
    }

    /// Mode-blind HUD binding over one `MatchSnapshot` (Live Player, Live Spectator, or Recording).
    /// Displays `inspected_seat = snap.viewpoint.focus.or(snap.authority.seat).or(first_player)`;
    /// command buttons are active iff `snap.phase == Phase::Playing && snap.authority.seat == inspected_seat`.
    pub fn bind<F>(&mut self, snap: &MatchSnapshot<'_>, quotes: Option<F>) -> Result<Work, Error>
    where
        F: Fn(ItemId) -> Quote,
    {
        let frame = snap
            .frame
            .as_ref()
            .ok_or(Error::InvalidBinding("no displayed match"))?;
        let now = ui_time(snap.at);
        if now < self.hud.ui.time() {
            return Err(Error::TimeRegression);
        }
        let inspected_seat = snap
            .viewpoint
            .focus
            .or(snap.authority.seat)
            .or_else(|| frame.players().first().map(|p| p.slot));
        let player =
            inspected_seat.and_then(|slot| frame.players().iter().find(|p| p.slot == slot));
        if snap.authority.seat.is_some() && snap.authority.seat == inspected_seat {
            let local = player.ok_or(Error::InvalidBinding("unknown local seat"))?;
            if local.gold.is_none() {
                return Err(Error::InvalidBinding("withheld local gold"));
            }
        }
        let can_command = snap.phase == Phase::Playing
            && snap.authority.seat.is_some()
            && snap.authority.seat == inspected_seat;
        let gold = player.and_then(|p| p.gold).unwrap_or(0);
        let unit = inspected_seat
            .and_then(|slot| frame.hero(slot))
            .map(|hero| hero.observation());
        if let Some(seat) = inspected_seat {
            self.slots(frame, seat, unit, can_command)?;
        } else {
            self.controls.clear();
            self.abilities.clear();
        }
        if let Some(board) = &mut self.scores {
            score_rows(
                board,
                &self.hud.ui,
                &mut self.hero_names,
                frame,
                snap.lobby,
                player,
            )?;
        }
        let winner = match snap.phase {
            Phase::Ended(Outcome::Finished(Team::Radiant)) => Some(hud::Winner::Radiant),
            Phase::Ended(Outcome::Finished(Team::Dire)) => Some(hud::Winner::Dire),
            _ => None,
        };
        self.messages.clear();
        self.messages.extend(
            snap.chat
                .iter()
                .rev()
                .filter(|line| line.at <= snap.at && line.heard.tick.is_some())
                .filter_map(|line| line.message.as_ref())
                .take(self.hud.chat_capacity())
                .cloned(),
        );
        self.messages.reverse();
        let (courier, death, glyph, scan) = if can_command && let Some(active_player) = player {
            (
                self.controls.courier(frame, active_player)?,
                self.controls.death(frame, active_player)?,
                self.controls.glyph(frame)?,
                self.controls.scan(frame, active_player)?,
            )
        } else {
            self.controls.clear();
            let glyph = player
                .and_then(|p| frame.glyph_for(p.team))
                .map(|g| hud::TeamAbility {
                    action: None,
                    charges: g.charges.map(u16::from),
                    active: g.active_for > 0,
                    recharging: None,
                });
            let scan = frame.scan().map(|s| hud::TeamAbility {
                action: None,
                charges: Some(u16::from(s.charges)),
                ..Default::default()
            });
            (None, None, glyph, scan)
        };
        if !can_command {
            self.close_shop();
        }
        let mut top = scoreboard(frame)?;
        self.bind_topbar_slots(&mut top, frame, inspected_seat)?;
        self.collect_buffs(unit);
        let tip = self.resolve_tooltip(frame, player, unit);
        let portrait = player.and_then(|p| {
            self.hud_portraits
                .get(&p.hero)
                .or_else(|| self.hero_portraits.get(&p.hero))
                .cloned()
        });
        let hero_class = player
            .and_then(|p| dotaoss_core::hero_def(p.hero))
            .map(|d| d.key);
        let scepter = player.is_some_and(|p| {
            p.scepter_active.unwrap_or(false) || p.upgrades.is_some_and(|u| u.scepter_blessing)
        });
        let shard = player.is_some_and(|p| p.upgrades.is_some_and(|u| u.shard));
        let map = self.build_minimap(frame);
        let shop = if can_command && let Some(seat) = snap.authority.seat {
            self.shop.bind(frame, seat, quotes)?
        } else {
            hud::ShopView::default()
        };
        let facts = hud::HudFacts {
            tooltip: tip.as_ref(),
            shop,
            chat: hud::ChatView {
                messages: &self.messages,
                ..Default::default()
            },
            map,
            scoreboard: self.scores.as_ref(),
            controls: hud::HudControls {
                courier,
                death,
                glyph,
                scan,
                end: winner.map(|winner| hud::GameEnd {
                    winner,
                    continue_action: None,
                    signout_delayed: false,
                }),
                ..Default::default()
            },
            gold,
            flipped: self.flipped,
            abilities: &self.abilities,
            inventory: unit
                .map(|actor| inventory(actor, frame.rate(), &self.item_icons))
                .transpose()?
                .unwrap_or_default(),
            hero: player.zip(unit).map(|(p, actor)| stats(actor, p)),
            portrait,
            hero_class,
            scepter,
            shard,
            buffs: &self.buffs,
            top,
            ..Default::default()
        };
        let work = self.hud.bind(now, &facts)?;
        self.shown = Some(DisplayedHud {
            stamp: frame.presented(),
            command_seat: (snap.phase == Phase::Playing)
                .then_some(snap.authority.seat)
                .flatten(),
        });
        Ok(work)
    }

    fn resolve_tooltip(
        &self,
        frame: &WorldFrame<'_>,
        player: Option<&PlayerView>,
        unit: Option<&UnitView>,
    ) -> Option<hud::Tooltip> {
        let art = tooltip::TooltipArt {
            ability_icons: &self.ability_icons,
            item_icons: &self.item_icons,
            ability_specials: &self.ability_specials,
            ability_hosts: &self.ability_hosts,
            ability_buttons: &self.ability_buttons,
            abilities: &self.abilities,
            item_hosts: &self.item_hosts,
            item_buttons: &self.item_buttons,
            flipped: self.flipped,
        };
        tooltip::resolve(&self.hud, frame, player, unit, &art)
    }

    fn collect_buffs(&mut self, unit: Option<&UnitView>) {
        self.buffs.clear();
        let Some(actor) = unit else { return };
        for effect in &actor.effects {
            let Some(def) = dotaoss_core::effect_def(effect.id) else {
                continue;
            };
            if def.hidden {
                continue;
            }
            let icon = effect.inflictor.and_then(|inf| match inf {
                Inflictor::Ability(ab) => self.ability_icons.get(&ab).cloned(),
                Inflictor::Item(it) => self.item_icons.get(&it).cloned(),
                _ => None,
            });
            let duration = effect
                .ticks_left
                .zip(effect.ticks_total)
                .and_then(|(left, total)| Ratio::fraction(left, total));
            self.buffs.push(hud::BuffSlot {
                icon,
                harmful: def.harmful,
                stacks: effect.stacks,
                duration,
                undispellable: !def.dispellable && !def.strong_dispellable,
            });
        }
    }

    fn build_minimap(&self, frame: &WorldFrame<'_>) -> Option<Arc<hud::Minimap>> {
        let terrain = self.minimap.as_ref()?;
        let mut markers = Vec::new();
        if let Some([min_x, min_y, span_x, span_y]) = self.map_bounds
            && span_x > 0
            && span_y > 0
        {
            let span_x = i64::from(span_x);
            let span_y = i64::from(span_y);
            for player in frame.players() {
                let Some(hero) = frame.hero(player.slot) else {
                    continue;
                };
                let Some(icon) = self.minimap_icons.get(&player.hero).cloned() else {
                    continue;
                };
                let pos = hero.observation().pos;
                let wx = i64::from(pos.x.to_int());
                let wy = i64::from(pos.y.to_int());
                let nx = (wx - i64::from(min_x)).clamp(0, span_x) as u32;
                let ny = (i64::from(min_y) + span_y - wy).clamp(0, span_y) as u32;
                if let (Some(rx), Some(ry)) = (
                    Ratio::fraction(nx, span_x as u32),
                    Ratio::fraction(ny, span_y as u32),
                ) {
                    markers.push(hud::Marker {
                        center: [rx, ry],
                        image: icon,
                        action: None,
                    });
                }
            }
        }
        Some(Arc::new(hud::Minimap {
            terrain: terrain.clone(),
            sight: None,
            markers,
        }))
    }

    fn slots(
        &mut self,
        frame: &WorldFrame<'_>,
        seat: dotaoss_proto::SlotId,
        actor: Option<&UnitView>,
        can_command: bool,
    ) -> Result<(), Error> {
        let stamp = frame.presented();
        let changed_feed = self.shown.is_some_and(|d| {
            let p = d.stamp;
            (p.match_id, p.viewer, p.epoch) != (stamp.match_id, stamp.viewer, stamp.epoch)
        });
        if changed_feed {
            self.controls.clear();
        }
        let mut slots = actor.into_iter().flat_map(|unit| {
            unit.abilities
                .iter()
                .enumerate()
                .filter(|(_, ability)| ability.visible)
                .map(move |(slot, ability)| (unit, slot, ability))
        });
        self.abilities.clear();
        for (index, button) in self.buttons.iter_mut().enumerate() {
            let visible = slots.next();
            let binding = if can_command {
                visible.and_then(|(unit, slot, _)| Binding::at(unit, seat, AbilitySlot(slot as u8)))
            } else {
                None
            };
            if changed_feed || button.binding != binding {
                button.revision = button
                    .revision
                    .checked_add(1)
                    .ok_or(Error::Limit("ability binding revision"))?;
                button.binding = binding;
            }
            if let Some((unit, _, a)) = visible {
                let cost = a.mana_cost.unwrap_or(0);
                self.abilities.push(hud::AbilitySlot {
                    content: hud::AbilityId::new(u32::from(a.id.0) + 1),
                    enabled: !a.passive && a.enabled != Some(false),
                    passive: a.passive,
                    learned: a.level.is_some_and(|level| level > 0),
                    insufficient_mana: cost > unit.mana,
                    mana_cost: cost
                        .try_into()
                        .map_err(|_| Error::Limit("ability mana cost"))?,
                    cooldown: cooldown(a.cooldown_left, frame.rate())?,
                    charges: (a.charges > 0 || a.charge_restore_left > 0)
                        .then_some(u16::from(a.charges)),
                    icon: self.ability_icons.get(&a.id).cloned(),
                    action: can_command.then(|| ActionId::new(index as u32, button.revision)),
                    selected: a.on,
                    ..Default::default()
                });
            }
        }
        if slots.next().is_some() {
            return Err(Error::Limit("missing ability button"));
        }
        Ok(())
    }

    fn bind_topbar_slots(
        &mut self,
        top: &mut hud::TopBar,
        frame: &WorldFrame<'_>,
        inspected_seat: Option<SlotId>,
    ) -> Result<(), Error> {
        let mut next_slots = [None; 10];
        let mut rad = 0usize;
        let mut dire = 0usize;
        for player in frame.players() {
            match player.team {
                Team::Radiant if rad < 5 => {
                    next_slots[rad] = Some(player.slot);
                    rad += 1;
                }
                Team::Dire if dire < 5 => {
                    next_slots[5 + dire] = Some(player.slot);
                    dire += 1;
                }
                _ => {}
            }
        }
        if self.top_revision == 0 || next_slots != self.top_slots {
            self.top_revision = self
                .top_revision
                .checked_add(1)
                .ok_or(Error::Limit("topbar focus revision"))?;
            self.top_slots = next_slots;
        }
        let mut rad = 0usize;
        let mut dire = 0usize;
        for player in frame.players() {
            let portrait = self.hero_portraits.get(&player.hero).cloned();
            let action = Some(ActionId::new(
                TOP_FOCUS_BASE + u32::from(player.slot.0),
                self.top_revision,
            ));
            let slot = match player.team {
                Team::Radiant => {
                    let s = top.radiant.get_mut(rad);
                    rad += 1;
                    s
                }
                Team::Dire => {
                    let s = top.dire.get_mut(dire);
                    dire += 1;
                    s
                }
                Team::Neutral | Team::Demo => None,
            };
            if let Some(entry) = slot {
                entry.portrait = portrait;
                entry.action = action;
                entry.selected = Some(player.slot) == inspected_seat;
            }
        }
        Ok(())
    }

    pub fn pointer(
        &mut self,
        at: Instant,
        source: Pointer,
        event: PointerEvent,
    ) -> Result<Option<HudPress>, Error> {
        let Some(target) = self.hud.ui.pointer(ui_time(at), source, event)?.activate else {
            return Ok(None);
        };
        if let Some(action) = target.action {
            if !self.hud.ui.is_current(target) {
                return Ok(None);
            }
            if let Some(offset) = action.key().checked_sub(TOP_FOCUS_BASE)
                && offset < 256
            {
                if action.revision() != self.top_revision {
                    return Ok(None);
                }
                return Ok(Some(HudPress::Command(Input::Focus(Some(SlotId(
                    offset as u8,
                ))))));
            }
            let Some(button) = self.buttons.get(action.key() as usize) else {
                return Ok(self.shown.and_then(|displayed| {
                    let seat = displayed.command_seat?;
                    self.shop
                        .resolve(action, displayed.stamp, seat)
                        .or_else(|| self.controls.resolve(action, displayed.stamp))
                }));
            };
            if button.panel != target.panel || action.revision() != button.revision {
                return Ok(None);
            }
            return Ok(self.shown.zip(button.binding).map(|(displayed, binding)| {
                HudPress::Ability(AbilityPress {
                    stamp: displayed.stamp,
                    binding,
                })
            }));
        }
        // Fallback: clicking any non-action child inside a topbar hero frame still focuses that slot.
        let top = self.hud.top_player_panels();
        let mut cursor = Some(target.panel);
        while let Some(id) = cursor {
            if let Some(index) = top.iter().position(|&panel| panel == id) {
                return Ok(self
                    .top_slots
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|slot| HudPress::Command(Input::Focus(Some(slot)))));
            }
            cursor = self.hud.ui.panel(id).ok().and_then(|p| p.parent);
        }
        Ok(None)
    }
}

fn cooldown(ticks: u32, rate: TickRate) -> Result<Option<hud::Cooldown>, Error> {
    if ticks == 0 {
        return Ok(None);
    }
    let micros = (u64::from(ticks) * 1_000_000).div_ceil(u64::from(rate.hz()));
    // The pin discloses remaining time alone. Zero denominator leaves the
    // radial fill unbound while retaining the independently known digits.
    Ok(Some(hud::Cooldown {
        remaining_micros: micros.try_into().map_err(|_| Error::Limit("cooldown"))?,
        duration_micros: 0,
    }))
}

fn inventory(
    unit: &UnitView,
    rate: TickRate,
    icons: &BTreeMap<ItemId, Image>,
) -> Result<hud::Inventory, Error> {
    let mut slots = hud::Inventory::default();
    let item = |value: &ItemView| -> Result<hud::ItemSlot, Error> {
        Ok(hud::ItemSlot {
            content: hud::ItemId::new(u32::from(value.id.0) + 1),
            icon: icons.get(&value.id).cloned(),
            cooldown: cooldown(value.cooldown_left, rate)?,
            charges: value.charges.map(u16::from),
            passive: value.aim.is_none(),
            mana_cost: value
                .mana_cost
                .try_into()
                .map_err(|_| Error::Limit("item mana cost"))?,
            insufficient_mana: value.mana_cost > unit.mana,
            learned: true,
            ..Default::default()
        })
    };
    for (slot, value) in slots.items.iter_mut().zip(&unit.items) {
        if let Some(value) = value {
            *slot = item(value)?;
        }
    }
    if let Some(scroll) = &unit.town_portal {
        slots.teleport = item(scroll)?;
    }
    if let Some(neutral) = &unit.neutral {
        slots.neutral.content = hud::ItemId::new(u32::from(neutral.artifact.0) + 1);
        slots.neutral.icon = icons.get(&neutral.artifact).cloned();
        slots.neutral.cooldown = cooldown(neutral.cooldown_left, rate)?;
    }
    Ok(slots)
}

fn resource(current: i32, maximum: i32, regen: Fixed) -> hud::Resource {
    let tenths = i64::from(regen.raw) * 10;
    let rounded = (tenths.abs() + 32768) >> 16;
    hud::Resource {
        current: current.max(0) as u32,
        maximum: maximum.max(0) as u32,
        regen_tenths: (rounded * tenths.signum()) as i32,
    }
}

fn stats(unit: &UnitView, player: &PlayerView) -> hud::HeroStats {
    let xp = dotaoss_core::rules::XP_THRESHOLDS.get(usize::from(player.level.saturating_sub(1))..);
    let experience = match xp {
        Some([base, next, ..]) => Ratio::fraction(
            player.xp.saturating_sub(*base).max(0) as u32,
            (next - base) as u32,
        ),
        _ => None,
    };
    let stats = hud::Stats {
        damage: unit.attack_damage,
        armor: unit.armor.to_int(),
        movement: unit.move_speed.to_int(),
        attack_speed: unit.attack_speed,
        strength: unit.attributes.strength.to_int(),
        agility: unit.attributes.agility.to_int(),
        intelligence: unit.attributes.intelligence.to_int(),
        magic_resistance: dotaoss_core::magic_resist_bp(unit.magic_resist) / 100,
        physical_resistance: (10000
            - dotaoss_core::mitigate(10000, DamageKind::Physical, unit.armor, 0))
            / 100,
    };
    hud::HeroStats {
        hero: crate::selection::hero_key(player.hero),
        health: resource(unit.hp, unit.max_hp, unit.hp_regen),
        mana: resource(unit.mana, unit.max_mana, unit.mana_regen),
        level: u16::from(unit.level),
        experience,
        dead: false,
        stats,
    }
}

fn scoreboard(frame: &WorldFrame<'_>) -> Result<hud::TopBar, Error> {
    let seconds = frame.game_time().micros().div_euclid(1_000_000);
    let mut top = hud::TopBar {
        game_seconds: Some(seconds as i32),
        night: frame.night(),
        ..Default::default()
    };
    let mut radiant = top.radiant.iter_mut();
    let mut dire = top.dire.iter_mut();
    for player in frame.players() {
        let (slot, score) = match player.team {
            Team::Radiant => (radiant.next(), &mut top.radiant_score),
            Team::Dire => (dire.next(), &mut top.dire_score),
            _ => continue,
        };
        *score = score
            .checked_add(player.kills)
            .ok_or(Error::Limit("team score"))?;
        let slot = slot.ok_or(Error::Limit("team seats"))?;
        slot.hero = Some(crate::selection::hero_key(player.hero));
        if player.respawn_left > 0 {
            let seconds = player.respawn_left.div_ceil(u32::from(frame.rate().hz()));
            slot.respawn_seconds = Some(seconds.try_into().map_err(|_| Error::Limit("respawn"))?);
        }
        if let Some(hero) = frame.hero(player.slot) {
            let u = hero.observation();
            slot.health = Ratio::fraction(u.hp.max(0) as u32, u.max_hp.max(0) as u32);
            slot.mana = Ratio::fraction(u.mana.max(0) as u32, u.max_mana.max(0) as u32);
        }
    }
    Ok(top)
}

fn score_rows(
    board: &mut hud::Scoreboard,
    ui: &Ui,
    names: &mut BTreeMap<u16, LocKey>,
    frame: &WorldFrame<'_>,
    lobby: LobbyView<'_>,
    local: Option<&PlayerView>,
) -> Result<(), Error> {
    for (side, rows) in [
        (Team::Radiant, &mut board.radiant),
        (Team::Dire, &mut board.dire),
    ] {
        let mut players = frame.players().iter().filter(|p| p.team == side);
        for slot in rows {
            let Some(player) = players.next() else {
                *slot = None;
                continue;
            };
            let name = lobby
                .seats
                .iter()
                .find(|s| s.slot == player.slot)
                .map_or("", |s| s.name.as_str());
            let row = slot.get_or_insert_default();
            if row.name.as_str() != name {
                row.name = PlayerText::new(name)?;
            }
            let token = match names.entry(player.hero.0) {
                alloc::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                alloc::collections::btree_map::Entry::Vacant(entry) => {
                    let def = dotaoss_core::hero_def(player.hero)
                        .ok_or(Error::InvalidBinding("unknown hero"))?;
                    entry.insert(ui.token(def.key)?)
                }
            };
            row.hero_name = Some(token.clone());
            row.local = local.is_some_and(|l| player.slot == l.slot);
            row.enemy = local.is_some_and(|l| player.team != l.team);
            row.level = Some(u16::from(player.level));
            row.kills = player.kills;
            row.deaths = player.deaths;
            row.assists = player.assists;
            row.gold = player.gold.map(|v| v.max(0) as u32);
        }
    }
    Ok(())
}
