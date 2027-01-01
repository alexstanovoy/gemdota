//! Data-driven Hero Demo panel controller: maps stock `hud_hero_demo.vxml_c` controls and
//! cooked [`HeroDemoAddon`] script metadata through a client-provided resolver backed by
//! `dotaoss_client_sdk::hero_demo`, keeping `gemdota_engine` `#![no_std]` with zero hand-mapped
//! button constants, rune tables, or per-button match arms.
use super::{DisplayedHud, HudPress, MatchHud};
use crate::api::{Action, Control, Input, MatchSnapshot, PauseRight, WorldFrame};
use crate::upgrade::{UPGRADES, chooses, is_held};
use alloc::{
    borrow::ToOwned,
    collections::{BTreeMap, BTreeSet},
    format,
    string::String,
    vec::Vec,
};
use dotaoss_proto::{Attribute, Cheat, CheatSwitches, EntityId, HeroId, Vec2};
use gemdota_assets::{HeroDemoAddon, HeroDemoArgKind};
use gemdota_ui::{ActionId, Error, Image, PlayerText, Ui, UiText, hud};

const HERO_DEMO_CONTROL_BASE: u32 = (1 << 21) + 1;
const HERO_DEMO_CONTROL_MAX: u32 = 192;
const HERO_DEMO_SEARCH_KEY: u32 = (1 << 21) + 200;
const HERO_DEMO_PICK_HERO_BASE: u32 = (1 << 21) + 256;
const HERO_DEMO_LANE_CREEP_BASE: u32 = (1 << 21) + 512;
const HERO_DEMO_NEUTRAL_BASE: u32 = (1 << 21) + 640;
const HERO_DEMO_SEARCH_MAX_CHARS: usize = 32;

/// The column of the picker that has the heroes of an attribute. The universal ones have none.
const fn picker_column(primary: Option<Attribute>) -> usize {
    match primary {
        Some(Attribute::Strength) => 0,
        Some(Attribute::Agility) => 1,
        Some(Attribute::Intelligence) => 2,
        None => 3,
    }
}

// Every hero of the game has a card in its column, and a key of its own.
const _: () = {
    let mut cards = [0; hud::DEMO_PICKER_COLUMNS];
    let mut index = 0;
    while index < dotaoss_core::HEROES.len() {
        let hero = &dotaoss_core::HEROES[index];
        let column = picker_column(hero.unit.primary);
        cards[column] += 1;
        assert!(cards[column] <= hud::DEMO_PICKER_COLUMN_CAPACITY);
        assert!(HERO_DEMO_PICK_HERO_BASE + (hero.id.0 as u32) < HERO_DEMO_LANE_CREEP_BASE);
        index += 1;
    }
};

/// Host-side action produced by a Hero Demo button (non-cheat transport/leave commands).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoHostCommand {
    Pause,
    Disconnect,
}

/// Snapshot of current Hero Demo state passed into the client-supplied addon resolver.
#[derive(Clone, Copy, Debug)]
pub struct DemoContext {
    pub cheats: CheatSwitches,
    pub night: bool,
    pub invulnerable: bool,
    pub hero_at: Vec2,
    pub spawn_hero: Option<HeroId>,
    /// Whether what is selected is a hero that chooses what an upgrade does and is yet to get it:
    /// the Scepter and the Shard.
    pub upgrades_to_get: [bool; 2],
}

/// Resolved effect of a single Hero Demo addon button press or toggle query.
#[derive(Clone, Debug, Default)]
pub struct ResolvedDemoEvent {
    pub supported: bool,
    pub cheats: Vec<Cheat>,
    pub host_command: Option<DemoHostCommand>,
    pub switch_state: Option<bool>,
    pub acts_on_entity: bool,
}

/// Stateless resolver callback supplied by `gemdota_client` using `dotaoss_client_sdk::hero_demo`.
pub type HeroDemoResolverFn =
    fn(&HeroDemoAddon, DemoContext, &str, HeroDemoArgKind, Option<&str>) -> ResolvedDemoEvent;

/// Hydrated Hero Demo addon metadata, textures, and resolver supplied by the client.
#[derive(Clone)]
pub struct HeroDemoArt {
    pub addon: HeroDemoAddon,
    pub emoticons: Vec<(String, Image)>,
    pub unit_icons: BTreeMap<String, Image>,
    pub resolve: HeroDemoResolverFn,
}

impl HeroDemoArt {
    pub fn images(&self) -> impl Iterator<Item = &Image> {
        let emoticons = self.emoticons.iter().map(|(_, icon)| icon);
        emoticons.chain(self.unit_icons.values())
    }
}

#[derive(Clone, Debug)]
enum ParsedControl {
    ToggleMinimized,
    TogglePicker,
    ClosePicker,
    ToggleAdvanced(hud::HeroDemoAdvanced),
    CloseAdvanced,
    CreepTier(usize),
    AddonEvent {
        event: String,
        literal_arg: Option<String>,
    },
    JsWrapper(String),
    Unsupported,
}

#[derive(Clone, Default)]
pub(super) struct HeroDemoState {
    art: Option<HeroDemoArt>,
    parsed_controls: Vec<ParsedControl>,
    visible: bool,
    minimized: bool,
    advanced: hud::HeroDemoAdvanced,
    picker_open: bool,
    search_focused: bool,
    search_text: String,
    search_query: Option<PlayerText>,
    creep_tier: usize,
    spawn_hero: Option<HeroId>,
    active_lane_units: Vec<String>,
    active_neutral_units: [Vec<String>; hud::DEMO_NEUTRAL_CAMP_COUNT],
    demo_ctx: Option<DemoContext>,
    /// The units in hand: what the demo does to the selected ones, it does to them.
    hand: Vec<EntityId>,
    /// The units that the demo's button keeps from all damage. The match tells that of none of them.
    invulnerable: BTreeSet<EntityId>,
    paused: bool,
    can_pause: bool,
    revision: u64,
}

pub(super) struct HeroDemoFrame<'a> {
    pub(super) snap: &'a MatchSnapshot<'a>,
    pub(super) frame: &'a WorldFrame<'a>,
    pub(super) player: Option<&'a dotaoss_proto::PlayerView>,
    pub(super) unit: Option<&'a dotaoss_proto::UnitView>,
    /// The upright pictures of the heroes, that the picker cuts its squares from.
    pub(super) faces: &'a BTreeMap<HeroId, Image>,
}

impl HeroDemoState {
    pub(super) fn new(onactivates: &[String]) -> Self {
        Self {
            parsed_controls: onactivates.iter().map(|s| parse_onactivate(s)).collect(),
            revision: 1,
            ..Self::default()
        }
    }

    pub(super) fn set_art(&mut self, art: HeroDemoArt) {
        self.art = Some(art);
        self.bump_revision();
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    pub(super) fn search_focused(&self) -> bool {
        self.visible && self.picker_open && self.search_focused
    }

    /// The buttons stay the same ones, so that a press on a hero goes on while this changes.
    pub(super) fn set_search_focused(&mut self, focused: bool) {
        self.search_focused = focused;
    }

    /// What Escape does to the picker: first it leaves the search, then it closes.
    pub(super) fn escape_picker(&mut self) -> bool {
        if !self.visible || !self.picker_open {
            return false;
        }
        if self.search_focused {
            self.search_focused = false;
        } else {
            self.close_picker();
        }
        true
    }

    pub(super) fn close_picker(&mut self) {
        if self.picker_open || self.search_focused || !self.search_text.is_empty() {
            self.picker_open = false;
            self.search_focused = false;
            self.search_text.clear();
            self.search_query = None;
            self.bump_revision();
        }
    }

    pub(super) fn push_search_char(&mut self, ch: char) -> Result<(), Error> {
        if !self.search_focused() || self.search_text.chars().count() >= HERO_DEMO_SEARCH_MAX_CHARS
        {
            return Ok(());
        }
        self.search_text.push(ch);
        self.search_query = Some(PlayerText::new(&self.search_text)?);
        Ok(())
    }

    pub(super) fn backspace_search(&mut self) -> Result<(), Error> {
        if !self.search_focused() {
            return Ok(());
        }
        if self.search_text.pop().is_some() {
            self.search_query = if self.search_text.is_empty() {
                None
            } else {
                Some(PlayerText::new(&self.search_text)?)
            };
        }
        Ok(())
    }

    pub(super) fn build_view(
        &mut self,
        ui: &Ui,
        hero_portraits: &BTreeMap<HeroId, Image>,
        shown: Option<DisplayedHud>,
        input: HeroDemoFrame<'_>,
    ) -> hud::HeroDemoView {
        let HeroDemoFrame {
            snap,
            frame,
            player,
            unit,
            faces,
        } = input;
        let Some(cheats) = frame.cheats() else {
            self.visible = false;
            self.invulnerable.clear();
            return hud::HeroDemoView::default();
        };
        let visible =
            snap.authority.seat.is_some() && snap.authority.seek.is_none() && frame.is_hero_demo();
        self.visible = visible;
        if !visible {
            self.invulnerable.clear();
            self.advanced = hud::HeroDemoAdvanced::None;
            self.close_picker();
            return hud::HeroDemoView::default();
        }
        let stamp = frame.presented();
        if shown.is_some_and(|d| d.stamp.match_id != stamp.match_id) {
            self.minimized = false;
            self.invulnerable.clear();
            self.advanced = hud::HeroDemoAdvanced::None;
            self.close_picker();
            self.creep_tier = 0;
            self.spawn_hero = None;
            self.bump_revision();
        }

        let seat = snap.authority.seat;
        let own_hero_id = seat.and_then(|slot| frame.own_hero_entity(slot));
        let hero_at = own_hero_id
            .and_then(|id| frame.unit(id))
            .map(|u| u.observation().pos)
            .unwrap_or(Vec2::ZERO);
        let spawn_hero = self
            .spawn_hero
            .or_else(|| player.map(|p| p.hero))
            .or_else(|| dotaoss_core::HEROES.first().map(|h| h.id));
        self.spawn_hero = spawn_hero;

        // The button asks the active unit, as the order goes to the hand and not to who is looked at.
        self.hand.clear();
        self.hand.extend_from_slice(snap.squad.units());
        let active = snap.squad.active();
        let invulnerable = active.is_some_and(|unit| self.invulnerable.contains(&unit));
        let upgrades_to_get = unit.zip(player).map_or([false; 2], |(unit, player)| {
            UPGRADES.map(|upgrade| chooses(player, unit) && !is_held(player, unit, upgrade))
        });
        self.demo_ctx = Some(DemoContext {
            cheats,
            night: frame.night(),
            invulnerable,
            hero_at,
            spawn_hero,
            upgrades_to_get,
        });
        self.paused = snap.pause.is_some();
        self.can_pause = matches!(
            snap.authority.pause,
            PauseRight::Request | PauseRight::Local
        );

        let rev = self.revision;
        let act = |key: u32| ActionId::new(key, rev);

        let has_lane_creeps = self
            .art
            .as_ref()
            .is_some_and(|a| !a.addon.lane_creep_tiers.is_empty());

        let mut controls = Vec::with_capacity(self.parsed_controls.len());
        for (idx, parsed) in self.parsed_controls.iter().enumerate() {
            let key = HERO_DEMO_CONTROL_BASE + idx as u32;
            let ctrl = match parsed {
                ParsedControl::ToggleMinimized => hud::HeroDemoControlView {
                    visible: true,
                    action: Some(act(key)),
                    selected: false,
                },
                ParsedControl::TogglePicker => hud::HeroDemoControlView {
                    visible: true,
                    action: Some(act(key)),
                    selected: self.picker_open,
                },
                ParsedControl::ClosePicker => hud::HeroDemoControlView {
                    visible: true,
                    action: self.picker_open.then(|| act(key)),
                    selected: false,
                },
                ParsedControl::ToggleAdvanced(tab) => hud::HeroDemoControlView {
                    visible: true,
                    action: Some(act(key)),
                    selected: self.advanced == *tab,
                },
                ParsedControl::CloseAdvanced => hud::HeroDemoControlView {
                    visible: true,
                    action: (self.advanced != hud::HeroDemoAdvanced::None).then(|| act(key)),
                    selected: false,
                },
                ParsedControl::CreepTier(tier) => hud::HeroDemoControlView {
                    visible: has_lane_creeps,
                    action: has_lane_creeps.then(|| act(key)),
                    selected: self.creep_tier == *tier,
                },
                ParsedControl::AddonEvent { event, literal_arg } => self.eval_control_view(
                    event,
                    HeroDemoArgKind::None,
                    literal_arg.as_deref(),
                    key,
                ),
                ParsedControl::JsWrapper(js_fn) => {
                    if let Some(js) = self
                        .art
                        .as_ref()
                        .and_then(|a| a.addon.js_actions.iter().find(|j| j.js_fn == *js_fn))
                    {
                        self.eval_control_view(&js.event, js.argument_kind, None, key)
                    } else {
                        hud::HeroDemoControlView::default()
                    }
                }
                ParsedControl::Unsupported => hud::HeroDemoControlView::default(),
            };
            controls.push(ctrl);
        }

        let (lane_creeps, neutral_camps) = self.build_spawner_views(rev);
        let picker = if self.picker_open {
            self.build_picker(ui, faces)
        } else {
            Default::default()
        };

        let spawn_hero_name = spawn_hero
            .and_then(dotaoss_core::hero_def)
            .and_then(|def| ui.token(def.key).ok())
            .map(UiText::Token);
        let spawn_hero_portrait = spawn_hero.and_then(|h| hero_portraits.get(&h).cloned());
        let emoticons = self
            .art
            .as_ref()
            .map(|a| a.emoticons.clone())
            .unwrap_or_default();

        hud::HeroDemoView {
            visible: true,
            minimized: self.minimized,
            advanced: self.advanced,
            picker_open: self.picker_open,
            spawn_hero_name,
            spawn_hero_portrait,
            picker,
            picker_filtering: !self.search_text.trim().is_empty(),
            search_action: Some(act(HERO_DEMO_SEARCH_KEY)),
            search_focused: self.search_focused,
            search_query: self.search_query.clone(),
            lane_creeps,
            neutral_camps,
            controls,
            emoticons,
        }
    }

    fn eval_control_view(
        &self,
        event: &str,
        arg_kind: HeroDemoArgKind,
        literal_arg: Option<&str>,
        key: u32,
    ) -> hud::HeroDemoControlView {
        let Some(art) = self.art.as_ref() else {
            return hud::HeroDemoControlView::default();
        };
        let Some(demo_ctx) = self.demo_ctx else {
            return hud::HeroDemoControlView::default();
        };
        let resolved = (art.resolve)(&art.addon, demo_ctx, event, arg_kind, literal_arg);
        if !resolved.supported {
            return hud::HeroDemoControlView::default();
        }
        let enabled = match resolved.host_command {
            Some(DemoHostCommand::Pause) => self.can_pause,
            Some(DemoHostCommand::Disconnect) => true,
            None => !resolved.cheats.is_empty(),
        };
        hud::HeroDemoControlView {
            visible: true,
            action: enabled.then(|| ActionId::new(key, self.revision)),
            // The stock panel marks only what has a switch. Pause and invulnerability do not.
            selected: resolved.switch_state.unwrap_or(false),
        }
    }

    fn build_spawner_views(
        &mut self,
        rev: u64,
    ) -> (
        Vec<hud::HeroDemoSpawnerOption>,
        [Vec<hud::HeroDemoSpawnerOption>; hud::DEMO_NEUTRAL_CAMP_COUNT],
    ) {
        self.active_lane_units.clear();
        for camp in &mut self.active_neutral_units {
            camp.clear();
        }
        let mut lane_out = Vec::new();
        let mut camps_out: [Vec<hud::HeroDemoSpawnerOption>; hud::DEMO_NEUTRAL_CAMP_COUNT] =
            core::array::from_fn(|_| Vec::new());
        let (Some(art), Some(demo_ctx)) = (self.art.as_ref(), self.demo_ctx) else {
            return (lane_out, camps_out);
        };
        if let Some(tier) = art.addon.lane_creep_tiers.get(self.creep_tier) {
            for sp in tier.iter().take(hud::DEMO_LANE_CREEP_CAPACITY) {
                let res = (art.resolve)(
                    &art.addon,
                    demo_ctx,
                    "SpawnUnitButtonPressed",
                    HeroDemoArgKind::None,
                    Some(&sp.spawn_unit),
                );
                if !res.supported {
                    continue;
                }
                let idx = self.active_lane_units.len();
                self.active_lane_units.push(sp.spawn_unit.clone());
                lane_out.push(hud::HeroDemoSpawnerOption {
                    icon: art.unit_icons.get(&sp.icon_unit).cloned(),
                    action: Some(ActionId::new(HERO_DEMO_LANE_CREEP_BASE + idx as u32, rev)),
                });
            }
        }
        for (camp_idx, camp) in art
            .addon
            .neutral_camps
            .iter()
            .take(hud::DEMO_NEUTRAL_CAMP_COUNT)
            .enumerate()
        {
            for sp in camp.iter().take(hud::DEMO_NEUTRAL_CAMP_CAPACITY) {
                let res = (art.resolve)(
                    &art.addon,
                    demo_ctx,
                    "SpawnUnitButtonPressed",
                    HeroDemoArgKind::None,
                    Some(&sp.spawn_unit),
                );
                if !res.supported {
                    continue;
                }
                let idx = self.active_neutral_units[camp_idx].len();
                self.active_neutral_units[camp_idx].push(sp.spawn_unit.clone());
                let key = HERO_DEMO_NEUTRAL_BASE
                    + (camp_idx * hud::DEMO_NEUTRAL_CAMP_CAPACITY + idx) as u32;
                camps_out[camp_idx].push(hud::HeroDemoSpawnerOption {
                    icon: art.unit_icons.get(&sp.icon_unit).cloned(),
                    action: Some(ActionId::new(key, rev)),
                });
            }
        }
        (lane_out, camps_out)
    }

    /// The heroes of each attribute by their names. A search finds them by what players call them
    /// as well.
    fn build_picker(
        &self,
        ui: &Ui,
        faces: &BTreeMap<HeroId, Image>,
    ) -> [Vec<hud::HeroDemoPickOption>; hud::DEMO_PICKER_COLUMNS] {
        let query = self.search_text.trim().to_lowercase();
        let text = |key: &str| {
            let token = ui.token(key).ok()?;
            Some(ui.locale().get(&token)?.to_lowercase())
        };
        core::array::from_fn(|column| {
            let has_face = |id| faces.is_empty() || faces.contains_key(id);
            let mut heroes: Vec<_> = dotaoss_core::HEROES
                .iter()
                .filter(|def| picker_column(def.unit.primary) == column && has_face(&def.id))
                .filter_map(|def| Some((text(def.key)?, def)))
                .collect();
            heroes.sort_by(|(one, _), (other, _)| one.cmp(other));
            let options = heroes.into_iter().filter_map(|(name, def)| {
                let aliases = text(&format!("{}__name_alias", def.key));
                let found = name.contains(&query)
                    || aliases.is_some_and(|aliases| {
                        aliases.split(';').any(|alias| alias.contains(&query))
                    });
                let key = HERO_DEMO_PICK_HERO_BASE + u32::from(def.id.0);
                Some(hud::HeroDemoPickOption {
                    name: ui.token(def.key).ok()?,
                    portrait: faces.get(&def.id).cloned(),
                    action: found.then(|| ActionId::new(key, self.revision)),
                })
            });
            options.collect()
        })
    }

    pub(super) fn resolve_action(
        &mut self,
        shown: Option<DisplayedHud>,
        action: ActionId,
    ) -> Option<HudPress> {
        if !self.visible || action.revision() != self.revision {
            return None;
        }
        let key = action.key();
        if key == HERO_DEMO_SEARCH_KEY {
            self.search_focused = true;
            return Some(HudPress::HudStateChanged);
        }
        if let Some(id) = key.checked_sub(HERO_DEMO_PICK_HERO_BASE)
            && let Some(hero) = dotaoss_core::HEROES
                .iter()
                .find(|h| u32::from(h.id.0) == id)
        {
            self.spawn_hero = Some(hero.id);
            self.close_picker();
            return Some(HudPress::HudStateChanged);
        }
        if let Some(idx) = key.checked_sub(HERO_DEMO_LANE_CREEP_BASE)
            && (idx as usize) < hud::DEMO_LANE_CREEP_CAPACITY
            && let Some(unit_name) = self.active_lane_units.get(idx as usize).cloned()
        {
            return self.dispatch_addon_event(
                shown,
                "SpawnUnitButtonPressed",
                HeroDemoArgKind::None,
                Some(&unit_name),
            );
        }
        if let Some(offset) = key.checked_sub(HERO_DEMO_NEUTRAL_BASE) {
            let camp_idx = (offset as usize) / hud::DEMO_NEUTRAL_CAMP_CAPACITY;
            let slot_idx = (offset as usize) % hud::DEMO_NEUTRAL_CAMP_CAPACITY;
            if let Some(unit_name) = self
                .active_neutral_units
                .get(camp_idx)
                .and_then(|c| c.get(slot_idx))
                .cloned()
            {
                return self.dispatch_addon_event(
                    shown,
                    "SpawnUnitButtonPressed",
                    HeroDemoArgKind::None,
                    Some(&unit_name),
                );
            }
        }
        let ctrl_idx = key.checked_sub(HERO_DEMO_CONTROL_BASE)?;
        if ctrl_idx >= HERO_DEMO_CONTROL_MAX {
            return None;
        }
        let parsed = self.parsed_controls.get(ctrl_idx as usize)?.clone();
        match parsed {
            ParsedControl::ToggleMinimized => {
                self.minimized = !self.minimized;
                if self.minimized {
                    self.advanced = hud::HeroDemoAdvanced::None;
                    self.close_picker();
                }
                self.bump_revision();
                Some(HudPress::HudStateChanged)
            }
            ParsedControl::TogglePicker => {
                if self.picker_open {
                    self.close_picker();
                } else {
                    self.picker_open = true;
                    self.search_focused = true;
                    self.advanced = hud::HeroDemoAdvanced::None;
                    self.bump_revision();
                }
                Some(HudPress::HudStateChanged)
            }
            ParsedControl::ClosePicker => {
                self.close_picker();
                Some(HudPress::HudStateChanged)
            }
            ParsedControl::ToggleAdvanced(tab) => {
                self.advanced = if self.advanced == tab {
                    hud::HeroDemoAdvanced::None
                } else {
                    self.close_picker();
                    tab
                };
                self.bump_revision();
                Some(HudPress::HudStateChanged)
            }
            ParsedControl::CloseAdvanced => {
                self.advanced = hud::HeroDemoAdvanced::None;
                self.bump_revision();
                Some(HudPress::HudStateChanged)
            }
            ParsedControl::CreepTier(tier) => {
                self.creep_tier = tier;
                self.bump_revision();
                Some(HudPress::HudStateChanged)
            }
            ParsedControl::AddonEvent { event, literal_arg } => self.dispatch_addon_event(
                shown,
                &event,
                HeroDemoArgKind::None,
                literal_arg.as_deref(),
            ),
            ParsedControl::JsWrapper(js_fn) => {
                let (event, arg_kind) = {
                    let js = self
                        .art
                        .as_ref()?
                        .addon
                        .js_actions
                        .iter()
                        .find(|j| j.js_fn == js_fn)?;
                    (js.event.clone(), js.argument_kind)
                };
                self.dispatch_addon_event(shown, &event, arg_kind, None)
            }
            ParsedControl::Unsupported => None,
        }
    }

    fn dispatch_addon_event(
        &mut self,
        shown: Option<DisplayedHud>,
        event: &str,
        arg_kind: HeroDemoArgKind,
        literal_arg: Option<&str>,
    ) -> Option<HudPress> {
        let art = self.art.as_ref()?;
        let demo_ctx = self.demo_ctx?;
        let resolved = (art.resolve)(&art.addon, demo_ctx, event, arg_kind, literal_arg);
        if !resolved.supported {
            return None;
        }
        match resolved.host_command {
            Some(DemoHostCommand::Pause) => {
                let ctrl = if self.paused {
                    Control::Resume
                } else {
                    Control::Pause
                };
                return Some(HudPress::Command(Input::Transport(ctrl)));
            }
            Some(DemoHostCommand::Disconnect) => return Some(HudPress::Disconnect),
            None => {}
        }
        let displayed = shown?;
        displayed.command_seat?;
        for cheat in &resolved.cheats {
            match *cheat {
                Cheat::Invulnerable { on: true } => self.invulnerable.extend(&self.hand),
                Cheat::Invulnerable { on: false } => {
                    self.invulnerable.retain(|unit| !self.hand.contains(unit));
                }
                _ => {}
            }
        }
        let stamp = displayed.stamp;
        let skip_own = arg_kind == HeroDemoArgKind::SelectedNonOwnEntity;
        let mut inputs: Vec<Input> = resolved
            .cheats
            .into_iter()
            .map(|cheat| {
                let action = if resolved.acts_on_entity {
                    Action::UnitCheat {
                        cheat,
                        skip_own_hero: skip_own,
                    }
                } else {
                    Action::Cheat(cheat)
                };
                Input::Play(stamp, action)
            })
            .collect();
        match inputs.len() {
            0 => None,
            1 => inputs.pop().map(HudPress::Command),
            _ => Some(HudPress::Commands(inputs)),
        }
    }
}

fn parse_onactivate(raw: &str) -> ParsedControl {
    let trimmed = raw.trim();
    let Some((name, rest)) = trimmed.split_once('(') else {
        return ParsedControl::Unsupported;
    };
    let fn_name = name.trim();
    let args = rest.trim().strip_suffix(')').unwrap_or(rest.trim()).trim();
    match fn_name {
        "SlideThumbActivate" => ParsedControl::ToggleMinimized,
        "ToggleHeroPicker" => ParsedControl::TogglePicker,
        "CloseHeroPicker" => ParsedControl::ClosePicker,
        "CloseAdvancedSettings" => ParsedControl::CloseAdvanced,
        "ToggleAdvancedSettings" => match args.parse::<u32>().ok() {
            Some(0) => ParsedControl::ToggleAdvanced(hud::HeroDemoAdvanced::Spawn),
            Some(2) => ParsedControl::ToggleAdvanced(hud::HeroDemoAdvanced::Global),
            _ => ParsedControl::Unsupported,
        },
        "OnCreepTypeSelected" => match args.parse::<usize>().ok() {
            Some(tier @ 0..=2) => ParsedControl::CreepTier(tier),
            _ => ParsedControl::Unsupported,
        },
        "FireCustomGameEvent_Str" => {
            let mut parts = args.split(',').map(unquote_arg);
            let Some(event) = parts.next().filter(|s| !s.is_empty()) else {
                return ParsedControl::Unsupported;
            };
            let literal_arg = parts.next().filter(|s| !s.is_empty()).map(str::to_owned);
            ParsedControl::AddonEvent {
                event: event.to_owned(),
                literal_arg,
            }
        }
        other if !other.is_empty() => ParsedControl::JsWrapper(other.to_owned()),
        _ => ParsedControl::Unsupported,
    }
}

fn unquote_arg(s: &str) -> &str {
    let t = s.trim();
    t.strip_prefix('\'')
        .and_then(|v| v.strip_suffix('\''))
        .or_else(|| t.strip_prefix('"').and_then(|v| v.strip_suffix('"')))
        .unwrap_or(t)
        .trim()
}

impl MatchHud {
    /// Supply cooked Hero Demo addon metadata, emoticons, and unit spawner icons.
    pub fn set_hero_demo_addon(&mut self, art: HeroDemoArt) {
        self.hero_demo.set_art(art);
    }

    /// Whether [`Self::set_hero_demo_addon`] has supplied the panel's controls and icons.
    #[must_use]
    pub fn has_hero_demo_addon(&self) -> bool {
        self.hero_demo.art.is_some()
    }

    #[must_use]
    pub fn hero_demo_search_focused(&self) -> bool {
        self.hero_demo.search_focused()
    }

    pub fn set_hero_demo_search_focused(&mut self, focused: bool) {
        self.hero_demo.set_search_focused(focused);
    }

    /// Whether Escape was for the hero picker, which leaves its search and then closes by it.
    pub fn escape_hero_demo_picker(&mut self) -> bool {
        self.hero_demo.escape_picker()
    }

    pub fn hero_demo_search_push_char(&mut self, ch: char) -> Result<(), Error> {
        self.hero_demo.push_search_char(ch)
    }

    pub fn hero_demo_search_backspace(&mut self) -> Result<(), Error> {
        self.hero_demo.backspace_search()
    }
}
